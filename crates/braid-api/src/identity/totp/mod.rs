//! Authenticator enrollment and verification outside the database writer.
//! Only the writer can install an enrollment or spend a factor.

use crate::credentials::{self, CredentialKind, CredentialSubject, MintedCredential};
use braid_db::{
    AccountStatus, EncryptedTotpSecret, IssuedCredential, NewRecoveryCode, RecoveryCodeHash,
    TotpEnrollment, User, VerifiedTotpStep,
};
use braid_rt::Rng;
use braid_types::{RecoveryCodeId, Timestamp, UserId};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use qrcode::{QrCode, render::svg};
use std::{error::Error, fmt, io};
use totp_rs::{Algorithm, Builder, Secret, Totp};
use zeroize::Zeroizing;

const SEED_BYTES: usize = 20;
const NONCE_BYTES: usize = 24;
const ENVELOPE_VERSION: u8 = 1;
const ENVELOPE_BYTES: usize = 1 + NONCE_BYTES + SEED_BYTES + 16;
const DOMAIN: &[u8] = b"braid:totp:v1\0";
const STEP_SECONDS: u64 = 30;
const MICROS_PER_SECOND: u64 = 1_000_000;
const STEP_MICROS: u64 = STEP_SECONDS * MICROS_PER_SECOND;
const RECOVERY_COUNT: usize = 10;

/// Verifies TOTP using the supplied instance secret-encryption key.
pub struct TotpService(XChaCha20Poly1305);

impl TotpService {
    /// Uses the instance key loaded by trusted wiring. Generating, storing
    /// and rotating that key are outside this service.
    pub fn new(instance_key: &[u8; 32]) -> Self {
        Self(XChaCha20Poly1305::new(instance_key.into()))
    }

    /// Prepares a fresh seed for the already-authorized account. Retain the
    /// pending handle server-side and reveal only the provisioning data to
    /// that account. The caller sets the exclusive deadline for the handle.
    pub fn begin_enrollment(
        &self,
        account: &User,
        issuer: &str,
        expires_at: Timestamp,
        rng: &impl Rng,
    ) -> Result<(PendingTotpEnrollment, TotpProvisioning), TotpError> {
        let label = account.username.as_str();
        if [issuer, label].into_iter().any(|part| {
            part.trim().is_empty() || part.contains(':') || part.chars().any(char::is_control)
        }) {
            return Err(TotpError::Provisioning);
        }
        let mut seed = Zeroizing::new([0; SEED_BYTES]);
        rng.fill_bytes(&mut *seed).map_err(TotpError::Entropy)?;
        let manual_key = Zeroizing::new(Secret::new_stack(*seed).to_base32());
        let issuer = utf8_percent_encode(issuer, NON_ALPHANUMERIC);
        let label = utf8_percent_encode(label, NON_ALPHANUMERIC);
        // The Key URI format defaults to SHA-1, six digits and 30 seconds.
        let uri = Zeroizing::new(format!(
            "otpauth://totp/{issuer}:{label}?secret={}&issuer={issuer}",
            manual_key.as_str()
        ));
        let qr_svg = QrCode::new(uri.as_bytes())
            .map_err(|_| TotpError::Provisioning)?
            .render::<svg::Color>()
            .min_dimensions(192, 192)
            .build();
        let secret = self.seal(account.id, &seed, rng)?;
        Ok((
            PendingTotpEnrollment {
                user: account.id,
                auth_version: account.auth_version,
                expires_at,
                secret,
            },
            TotpProvisioning {
                manual_key,
                uri,
                qr_svg: Zeroizing::new(qr_svg),
            },
        ))
    }

    /// Prepares the enrollment write after a matching code. Use the same
    /// account ID and auth version with `Db::enroll_totp` and release the
    /// recovery codes only after that write commits. An invalid or expired
    /// confirmation returns `None` and leaves the draft unchanged.
    pub fn confirm_enrollment(
        &self,
        pending: &PendingTotpEnrollment,
        account: &User,
        code: &str,
        now: Timestamp,
        rng: &impl Rng,
    ) -> Result<Option<(TotpEnrollment, RecoveryCodes)>, TotpError> {
        if pending.user != account.id
            || pending.auth_version != account.auth_version
            || now >= pending.expires_at
        {
            return Ok(None);
        }
        let Some(mut step) = self.verify(account, &pending.secret, code, now)? else {
            return Ok(None);
        };
        step.expires_at = step.expires_at.min(pending.expires_at);

        let (recovery_codes, issuance) = mint_recovery_codes(account.id, now, rng)?;
        Ok(Some((
            TotpEnrollment {
                secret: EncryptedTotpSecret::from_ciphertext(pending.secret.as_ciphertext().into()),
                confirmed_step: step,
                recovery_codes,
            },
            issuance,
        )))
    }

    /// Verifies against a seed loaded for this account and computes the
    /// matched step's fixed acceptance window. The caller submits the proof
    /// with the auth version of the same snapshot. The database rechecks the
    /// live account, enrollment, time window and replay floor when spending
    /// it; presenting the same code can produce the same proof again here.
    pub fn verify(
        &self,
        account: &User,
        encrypted: &EncryptedTotpSecret,
        code: &str,
        now: Timestamp,
    ) -> Result<Option<VerifiedTotpStep>, TotpError> {
        if account.status != AccountStatus::Enabled {
            return Ok(None);
        }
        let totp = profile(self.open(account.id, encrypted)?)
            .build()
            .expect("fixed TOTP profile with a 20-byte seed");
        verified_step(&totp, code, now)
    }

    fn seal(
        &self,
        user: UserId,
        seed: &[u8; SEED_BYTES],
        rng: &impl Rng,
    ) -> Result<EncryptedTotpSecret, TotpError> {
        let mut nonce = XNonce::default();
        rng.fill_bytes(&mut nonce).map_err(TotpError::Entropy)?;
        let ciphertext = self
            .0
            .encrypt(
                &nonce,
                Payload {
                    msg: seed,
                    aad: &secret_context(user),
                },
            )
            .map_err(|_| TotpError::Storage)?;
        let mut envelope = Vec::with_capacity(ENVELOPE_BYTES);
        envelope.push(ENVELOPE_VERSION);
        envelope.extend_from_slice(&nonce);
        envelope.extend_from_slice(&ciphertext);
        Ok(EncryptedTotpSecret::from_ciphertext(envelope))
    }

    fn open(&self, user: UserId, encrypted: &EncryptedTotpSecret) -> Result<Secret, TotpError> {
        let bytes = encrypted.as_ciphertext();
        if bytes.len() != ENVELOPE_BYTES || bytes[0] != ENVELOPE_VERSION {
            return Err(TotpError::Storage);
        }
        let (nonce, ciphertext) = bytes[1..].split_at(NONCE_BYTES);
        let nonce = XNonce::try_from(nonce).map_err(|_| TotpError::Storage)?;
        let seed = Zeroizing::new(
            self.0
                .decrypt(
                    &nonce,
                    Payload {
                        msg: ciphertext,
                        aad: &secret_context(user),
                    },
                )
                .map_err(|_| TotpError::Storage)?,
        );
        let seed = seed.as_slice().try_into().map_err(|_| TotpError::Storage)?;
        Ok(Secret::new_stack(seed))
    }
}

fn secret_context(user: UserId) -> [u8; DOMAIN.len() + 16] {
    let mut context = [0; DOMAIN.len() + 16];
    let (domain, subject) = context.split_at_mut(DOMAIN.len());
    domain.copy_from_slice(DOMAIN);
    subject.copy_from_slice(user.as_bytes());
    context
}

fn profile(seed: Secret) -> Builder {
    Builder::new()
        .with_algorithm(Algorithm::SHA1)
        .with_digits(6)
        .with_step_duration(STEP_SECONDS)
        .with_skew(1)
        .with_secret(seed)
}

fn verified_step(
    totp: &Totp,
    code: &str,
    now: Timestamp,
) -> Result<Option<VerifiedTotpStep>, TotpError> {
    let micros = u64::try_from(now.as_unix_micros()).map_err(|_| TotpError::Clock)?;
    let Some(step) = totp.check(code, micros / MICROS_PER_SECOND) else {
        return Ok(None);
    };
    // A code for step s can be presented during s-1, s, or s+1, with
    // no steps before the Unix epoch. The exclusive upper bound is s+2.
    let valid_from =
        i64::try_from(step.saturating_sub(1) * STEP_MICROS).map_err(|_| TotpError::Clock)?;
    let expires_at = i64::try_from((step + 2) * STEP_MICROS).map_err(|_| TotpError::Clock)?;
    Ok(Some(VerifiedTotpStep {
        step,
        valid_from: Timestamp::from_unix_micros(valid_from),
        expires_at: Timestamp::from_unix_micros(expires_at),
    }))
}

/// Unconfirmed encrypted seed bound to the account's auth version and
/// enrollment deadline. This is neither a wire type nor a login factor.
pub struct PendingTotpEnrollment {
    user: UserId,
    auth_version: u64,
    expires_at: Timestamp,
    secret: EncryptedTotpSecret,
}

/// Secret provisioning data. Do not log, cache or persist any representation.
pub struct TotpProvisioning {
    manual_key: Zeroizing<String>,
    uri: Zeroizing<String>,
    qr_svg: Zeroizing<String>,
}

impl TotpProvisioning {
    /// Unpadded Base32 key for manual entry with SHA-1, six digits and 30 seconds.
    pub fn manual_key(&self) -> &str {
        &self.manual_key
    }

    /// Standard authenticator URI containing the same key.
    pub fn uri(&self) -> &str {
        &self.uri
    }

    /// Standalone `image/svg+xml` QR with a quiet zone, generated locally.
    pub fn qr_svg(&self) -> &str {
        &self.qr_svg
    }
}

/// Issuance-only recovery code plaintext, separate from the hash-only write.
pub struct RecoveryCodes(Vec<MintedCredential>);

impl RecoveryCodes {
    /// Hand these to the account only after successful enrollment commit.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = &str> {
        self.0.iter().map(MintedCredential::bearer)
    }
}

/// Prepares a purpose-bound recovery digest. The writer checks it against an
/// unspent row in the live account's enrollment; this is not verification.
pub fn recovery_code_hash(code: &str) -> Option<RecoveryCodeHash> {
    CredentialKind::RecoveryCode
        .digest(code)
        .map(|digest| RecoveryCodeHash::from_bytes(*digest.as_bytes()))
}

fn mint_recovery_codes(
    user: UserId,
    now: Timestamp,
    rng: &impl Rng,
) -> Result<(Vec<NewRecoveryCode>, RecoveryCodes), TotpError> {
    let mut rows = Vec::<NewRecoveryCode>::with_capacity(RECOVERY_COUNT);
    let mut issuance = Vec::with_capacity(RECOVERY_COUNT);
    for _ in 0..RECOVERY_COUNT {
        let minted = credentials::mint(
            CredentialKind::RecoveryCode,
            CredentialSubject::Account(user),
            None,
            rng,
        )
        .map_err(TotpError::Entropy)?;
        let mut entropy = [0; 10];
        rng.fill_bytes(&mut entropy).map_err(TotpError::Entropy)?;
        let id = RecoveryCodeId::from_timestamp(now, entropy).map_err(|_| TotpError::Clock)?;
        let stored = minted.stored();
        let hash = RecoveryCodeHash::from_bytes(*stored.digest().as_bytes());
        if rows
            .iter()
            .any(|prior| prior.id == id || prior.issued.hash.ct_eq(&hash))
        {
            return Err(TotpError::DuplicateRecoveryCode);
        }
        rows.push(NewRecoveryCode {
            id,
            issued: IssuedCredential {
                hash,
                display_hint: stored.metadata().display_hint,
            },
        });
        issuance.push(minted);
    }
    Ok((rows, RecoveryCodes(issuance)))
}

/// Infrastructure or preparation failure, distinct from a rejected code.
#[derive(Debug)]
pub enum TotpError {
    /// The runtime could not provide fresh entropy.
    Entropy(io::Error),
    /// The label could not be encoded as authenticator provisioning data.
    Provisioning,
    /// The encrypted seed could not be produced or authenticated.
    Storage,
    /// The wall clock or proof window falls outside the supported time range.
    Clock,
    /// Entropy produced duplicate recovery code identifiers or digests.
    DuplicateRecoveryCode,
}

impl fmt::Display for TotpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Entropy(_) => "two-factor entropy unavailable",
            Self::Provisioning => "could not encode authenticator provisioning data",
            Self::Storage => "could not seal or open TOTP seed",
            Self::Clock => "TOTP clock out of range",
            Self::DuplicateRecoveryCode => "duplicate recovery code generated",
        })
    }
}

impl Error for TotpError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Entropy(error) => Some(error),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests;
