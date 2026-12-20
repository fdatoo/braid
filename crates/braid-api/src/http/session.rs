use crate::{
    CsrfPolicy, CsrfProof,
    credentials::{
        CredentialKind, CredentialSubject, MintedCredential,
        authenticate_web_session_with_activity, mint, present_pending_password,
    },
    http::{Verified, Verifier, VerifyRequest},
    identity::PasswordContinuation,
    registry::BrowserReply,
};
use braid_authz::Principal;
use braid_db::{
    Db, InstanceRole, NewWebSession, PendingPasswordPresentation, WebSession, WebSessionActivity,
    WebSessionClient, WebSessionHash,
};
use braid_rt::{Clock, Rng};
use braid_types::{Actor, ErrorCode, Timestamp, UserId, WebSessionId};
use hmac::{Hmac, KeyInit, Mac};
use http::{HeaderMap, HeaderValue, header};
use sha2::Sha256;
use std::{
    io,
    net::{IpAddr, SocketAddr},
};

use super::input::localhost_host;

#[cfg(test)]
mod tests;

const SECURE_NAME: &str = "__Host-braid_session";
const LOCAL_NAME: &str = "braid_session_dev";
/// Host-only HTTPS cookie for an uncompleted password sign-in.
pub(crate) const PENDING_PASSWORD_COOKIE: &str = "__Host-braid_pending_password";
const CSRF_HEADER: header::HeaderName = header::HeaderName::from_static("x-csrf-token");
const MICROS_PER_SECOND: i64 = 1_000_000;
const REJECTED: ErrorCode = ErrorCode::Unauthenticated;

/// Issues and verifies browser session cookies. The default requires HTTPS
/// on the browser-facing origin, including when TLS terminates at a proxy.
#[derive(Clone, Copy, Default)]
pub struct SessionCookies {
    localhost_http: bool,
}

impl SessionCookies {
    pub(super) fn is_secure(self) -> bool {
        !self.localhost_http
    }

    /// Explicit development override. Pass the actual listener bind address,
    /// never a peer or address derived from request headers. Do not use this
    /// mode behind a proxy. It uses a separate cookie name from HTTPS.
    pub fn localhost_http(bind: SocketAddr) -> io::Result<Self> {
        if !bind.ip().is_loopback() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "plain HTTP sessions require a loopback listener",
            ));
        }
        Ok(Self {
            localhost_http: true,
        })
    }

    /// Prepares an opaque bearer and separate selector before a domain write.
    /// Supply client metadata from trusted ingress, such as
    /// [`crate::RequestMetadata::web_session_client`]. Pass only
    /// [`PreparedWebSession::grant`] to the domain write.
    pub fn prepare(
        self,
        user: UserId,
        client: WebSessionClient,
        rt: &(impl Clock + Rng + ?Sized),
    ) -> io::Result<PreparedWebSession> {
        let now = rt.now();
        let mut entropy = [0; 10];
        rt.fill_bytes(&mut entropy)?;
        let id = WebSessionId::from_timestamp(now, entropy).map_err(io::Error::other)?;
        let expiry = WebSession::expiry_for_grant(now).map_err(io::Error::other)?;
        let secret = mint(
            CredentialKind::WebSession,
            CredentialSubject::Account(user),
            Some(expiry),
            rt,
        )?;
        Ok(PreparedWebSession {
            id,
            secret,
            cookies: self,
            client,
        })
    }

    /// Expires the same host-only cookie after a successful sign-out. A
    /// rejected request does not automatically clear it: a late 401 could
    /// otherwise erase a newer cookie issued by a concurrent sign-in.
    pub fn clear(self) -> SessionHeaders {
        SessionHeaders {
            cookie: Some(self.cookie("", 0)),
            csrf: None,
            pending: None,
        }
    }

    fn name(self) -> &'static str {
        if self.localhost_http {
            LOCAL_NAME
        } else {
            SECURE_NAME
        }
    }

    fn cookie(self, value: &str, max_age: i64) -> HeaderValue {
        let secure = if self.localhost_http { "" } else { "; Secure" };
        sensitive_header(&format!(
            "{}={value}; Path=/; Max-Age={max_age}; HttpOnly; SameSite=Lax{secure}",
            self.name()
        ))
    }
}

/// Material for one proposed web session. Has no formatting or serialization
/// implementation. Drop it if verification, grant, or commit fails.
pub struct PreparedWebSession {
    id: WebSessionId,
    secret: MintedCredential,
    cookies: SessionCookies,
    client: WebSessionClient,
}

impl PreparedWebSession {
    /// Selector, digest and client metadata for the atomic grant operation.
    pub fn grant(&self) -> NewWebSession {
        NewWebSession {
            id: self.id,
            hash: WebSessionHash::from_bytes(*self.secret.stored().digest().as_bytes()),
            display_hint: self.secret.stored().metadata().display_hint,
            client: self.client.clone(),
        }
    }

    /// Publishes the cookie and the browser-readable CSRF token. Call only
    /// with the session returned by a successful commit of this grant.
    /// The committed expiry is authoritative, and `now` samples response time.
    pub fn issue(
        self,
        committed: &WebSession,
        now: Timestamp,
    ) -> Result<SessionHeaders, ErrorCode> {
        if committed.id != self.id {
            return Err(ErrorCode::Internal);
        }
        let remaining = committed
            .expires_at
            .as_unix_micros()
            .saturating_sub(now.max(committed.created_at).as_unix_micros())
            / MICROS_PER_SECOND;
        if remaining <= 0 {
            return Err(REJECTED);
        }
        let bearer = self.secret.bearer();
        Ok(SessionHeaders {
            cookie: Some(
                self.cookies
                    .cookie(&format!("{}.{bearer}", self.id), remaining),
            ),
            csrf: Some(csrf_response_header(self.id, bearer)),
            pending: None,
        })
    }
}

/// The only credential response headers a route can attach. Values are
/// marked sensitive and must never be logged.
pub struct SessionHeaders {
    cookie: Option<HeaderValue>,
    csrf: Option<HeaderValue>,
    pending: Option<HeaderValue>,
}

impl SessionHeaders {
    /// Issues only the TLS-only continuation cookie, until the exclusive
    /// deadline committed by the first-factor writer.
    pub fn pending_password(
        continuation: &PasswordContinuation,
        expires_at: Timestamp,
        now: Timestamp,
    ) -> Result<Self, ErrorCode> {
        let age = expires_at
            .as_unix_micros()
            .saturating_sub(now.as_unix_micros())
            / MICROS_PER_SECOND;
        if age <= 0 {
            return Err(REJECTED);
        }
        let value = format!("{}.{}", continuation.selector(), continuation.bearer());
        Ok(Self {
            cookie: None,
            csrf: None,
            pending: Some(pending_cookie(&value, age.min(300))),
        })
    }

    /// Clears the continuation alongside a committed session grant.
    pub fn clearing_pending_password(mut self) -> Self {
        self.pending = Some(pending_cookie("", 0));
        self
    }

    /// Reads only the continuation cookie and binds it to the accepted peer.
    /// Presence and purpose do not prove it is live. Check that in `Db`.
    pub(crate) fn read_pending_password(
        headers: &HeaderMap,
        source: IpAddr,
    ) -> Result<PendingPasswordPresentation, ErrorCode> {
        let value = cookie_value(headers, PENDING_PASSWORD_COOKIE)?.ok_or(REJECTED)?;
        let (selector, bearer) = value.split_once('.').ok_or(REJECTED)?;
        present_pending_password(selector.parse().map_err(|_| REJECTED)?, bearer, source)
            .ok_or(REJECTED)
    }

    /// Writes a private session response, which must not be cached.
    pub(crate) fn apply(self, headers: &mut HeaderMap) {
        if let Some(cookie) = self.cookie {
            headers.append(header::SET_COOKIE, cookie);
        }
        if let Some(cookie) = self.pending {
            headers.append(header::SET_COOKIE, cookie);
        }
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        if let Some(csrf) = self.csrf {
            headers.insert(CSRF_HEADER, csrf);
        }
    }
}

impl Verifier for SessionCookies {
    async fn verify(
        &self,
        db: &impl Db,
        request: VerifyRequest<'_>,
    ) -> Result<Verified, ErrorCode> {
        // This verifier accepts only sessions. Never let an invalid explicit
        // credential fall back to another credential or anonymous access.
        if request.headers.contains_key(header::AUTHORIZATION) {
            return Err(REJECTED);
        }
        let Some(value) = cookie_value(request.headers, self.name())? else {
            return Ok(Verified::anonymous());
        };
        if self.localhost_http
            && !(request.peer.ip().is_loopback() && localhost_host(request.headers))
        {
            return Err(REJECTED);
        }
        let (selector, bearer) = value.split_once('.').ok_or(REJECTED)?;
        let id = selector.parse::<WebSessionId>().map_err(|_| REJECTED)?;
        let required = request.route.csrf == CsrfPolicy::Required;
        let valid = required && verify_csrf(id, bearer, request.headers);
        // Still check the credential on a rejected mutation, so a stale
        // cookie yields 401 rather than 403, but do not record activity.
        let activity = if required && !valid {
            WebSessionActivity::Skip
        } else {
            WebSessionActivity::Record
        };
        let user = authenticate_web_session_with_activity(db, id, bearer, activity)
            .await
            .map_err(|_| ErrorCode::Unavailable)?
            .ok_or(REJECTED)?;
        let csrf = if valid {
            CsrfProof::Verified
        } else {
            CsrfProof::MissingOrInvalid
        };
        Ok(Verified {
            actor: Actor::User { user: user.id },
            principal: Some(Principal {
                user: user.id,
                instance_admin: user.role == InstanceRole::Admin,
            }),
            web_session: Some(id),
            web_session_account: Some(user),
            csrf,
            session_headers: match request.route.browser_reply {
                BrowserReply::None => None,
                BrowserReply::Csrf => Some(SessionHeaders {
                    cookie: None,
                    csrf: Some(csrf_response_header(id, bearer)),
                    pending: None,
                }),
                BrowserReply::ClearCookie => Some(self.clear()),
            },
        })
    }
}

fn pending_cookie(value: &str, age: i64) -> HeaderValue {
    sensitive_header(&format!(
        "{PENDING_PASSWORD_COOKIE}={value}; Path=/; Max-Age={age}; HttpOnly; SameSite=Strict; Secure"
    ))
}

fn cookie_value<'a>(headers: &'a HeaderMap, name: &str) -> Result<Option<&'a str>, ErrorCode> {
    let mut result = None;
    for header in headers.get_all(header::COOKIE) {
        for pair in header.as_bytes().split(|byte| *byte == b';') {
            let pair = pair.trim_ascii();
            let (key, value) =
                pair.split_at(pair.iter().position(|b| *b == b'=').unwrap_or(pair.len()));
            if key.trim_ascii_end() == name.as_bytes() {
                if result.is_some() {
                    return Err(REJECTED);
                }
                let value = value.strip_prefix(b"=").ok_or(REJECTED)?;
                result = Some(str::from_utf8(value).map_err(|_| REJECTED)?);
            }
        }
    }
    Ok(result)
}

fn csrf_mac(id: WebSessionId, bearer: &str) -> Hmac<Sha256> {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(bearer.as_bytes()).expect("HMAC accepts any key length");
    mac.update(b"braid:web-session-csrf:v1\0");
    mac.update(id.as_bytes());
    mac
}

fn verify_csrf(id: WebSessionId, bearer: &str, headers: &HeaderMap) -> bool {
    let mut values = headers.get_all(CSRF_HEADER).into_iter();
    let Some(value) = values.next() else {
        return false;
    };
    let mut bytes = [0; 32];
    values.next().is_none()
        && hex::decode_to_slice(value.as_bytes(), &mut bytes).is_ok()
        && csrf_mac(id, bearer).verify_slice(&bytes).is_ok()
}

fn csrf_response_header(id: WebSessionId, bearer: &str) -> HeaderValue {
    sensitive_header(&hex::encode(csrf_mac(id, bearer).finalize().into_bytes()))
}

fn sensitive_header(text: &str) -> HeaderValue {
    let mut header =
        HeaderValue::from_str(text).expect("generated cookie and CSRF bytes are ASCII");
    header.set_sensitive(true);
    header
}
