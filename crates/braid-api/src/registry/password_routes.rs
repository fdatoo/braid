use super::*;
use crate::{
    credentials::present_pending_password,
    http::SessionCookies,
    identity::{
        PasswordOutcome, PasswordRequest, PasswordSignInBody, PasswordSignInError, Protocol,
        totp::{TotpService, recovery_code_hash},
    },
    request_meta::AuthorizedRequest,
};
use braid_authz::SignIn;
use braid_db::{
    PasswordCompletion, PasswordFactor, PendingPasswordContext, PendingPasswordHash,
    PendingPasswordPresentation, Request as DbRequest, SignInAttempt, SignInOutcome,
};
use braid_rt::{Clock, Rng};
use serde::{Deserialize, Deserializer};
use zeroize::Zeroizing;

/// The instance-wide entry to bounded first-factor verification.
pub trait PasswordStarter: Send + Sync {
    /// Starts an authorized attempt using trusted request context.
    fn start(
        &self,
        request: PasswordRequest,
        body: PasswordSignInBody,
    ) -> Pin<Box<dyn Future<Output = Result<PasswordOutcome, PasswordSignInError>> + Send + '_>>;

    /// Waits for already admitted first-factor work after ingress has stopped.
    fn drain(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
}

pub(crate) trait SessionRuntime: Clock + Rng {}
impl<T: Clock + Rng> SessionRuntime for T {}

#[derive(Clone, Copy)]
pub(crate) struct PasswordCall<'a> {
    pub(crate) starter: &'a dyn PasswordStarter,
    pub(crate) rt: &'a dyn SessionRuntime,
    pub(crate) totp: &'a TotpService,
    pub(crate) pending: Option<&'a PendingPasswordPresentation>,
    pub(crate) cookies: SessionCookies,
    pub(crate) allow_second_factor: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(super) enum PasswordReply {
    SignedIn,
    SecondFactorRequired,
    InvalidCredentials {
        remaining: u8,
    },
    Paused {
        /// First allowed attempt, in microseconds since the Unix epoch.
        until: i64,
    },
    PrehashLimited,
    UnsupportedProtocol,
}

#[derive(Serialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(super) enum CompletionReply {
    SignedIn,
    Paused {
        /// First allowed attempt, in microseconds since the Unix epoch.
        until: i64,
    },
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SecondFactorBody {
    method: FactorMethod,
    #[serde(deserialize_with = "factor_code")]
    #[schemars(with = "String", length(min = 1, max = 128))]
    code: Zeroizing<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum FactorMethod {
    Totp,
    RecoveryCode,
}

fn factor_code<'de, D: Deserializer<'de>>(input: D) -> Result<Zeroizing<String>, D::Error> {
    let code = Zeroizing::new(String::deserialize(input)?);
    if code.is_empty() || code.len() > 128 {
        return Err(serde::de::Error::custom("invalid factor code length"));
    }
    Ok(code)
}

pub(super) async fn load_password(
    services: &Services<'_, impl Db>,
    _ctx: &LoadContext<'_>,
    _body: &PasswordSignInBody,
) -> Result<Option<Loaded<'static, ()>>, ErrorCode> {
    let claimed = services
        .db
        .is_claimed()
        .await
        .map_err(|_| ErrorCode::Unavailable)?;
    Ok(claimed.then(|| sign_in_step(SignIn::Password, ())))
}

pub(super) async fn load_second_factor(
    services: &Services<'_, impl Db>,
    _ctx: &LoadContext<'_>,
    _body: &SecondFactorBody,
) -> Result<Option<Loaded<'static, (PendingPasswordPresentation, PendingPasswordContext)>>, ErrorCode>
{
    let pending = password_call(services)?
        .pending
        .ok_or(ErrorCode::Unauthenticated)?;
    let context = pending_context(services.db, pending).await?;
    if context.totp.is_none() {
        return Err(ErrorCode::Unauthenticated);
    }
    Ok(Some(sign_in_step(
        SignIn::SecondFactor,
        (
            PendingPasswordPresentation {
                id: pending.id,
                hash: PendingPasswordHash::from_bytes(*pending.hash.as_bytes()),
                source: pending.source,
            },
            context,
        ),
    )))
}

fn sign_in_step<T>(step: SignIn, value: T) -> Loaded<'static, T> {
    Loaded {
        value,
        resource: Resource::new(Target::SignIn(step)),
        visibility: None,
    }
}

pub(super) async fn sign_in_password(
    services: &Services<'_, impl Db>,
    request: &AuthorizedRequest<'_>,
    _instance: (),
    body: PasswordSignInBody,
) -> Result<SessionResponse<PasswordReply>, ErrorCode> {
    let call = password_call(services)?;
    let outcome = call
        .starter
        .start(
            PasswordRequest {
                request: DbRequest {
                    id: request.metadata.id,
                },
                protocol: Protocol::WebPassword,
                source: request.metadata.peer_ip,
            },
            body,
        )
        .await
        .map_err(|_| ErrorCode::Unavailable)?;
    let reply = match outcome {
        PasswordOutcome::InvalidCredentials { remaining } => {
            PasswordReply::InvalidCredentials { remaining }
        }
        PasswordOutcome::Paused { until } => PasswordReply::Paused {
            until: until.as_unix_micros(),
        },
        PasswordOutcome::PrehashLimited => PasswordReply::PrehashLimited,
        PasswordOutcome::UnsupportedProtocol => PasswordReply::UnsupportedProtocol,
        PasswordOutcome::Pending {
            continuation,
            expires_at,
        } => {
            let pending = present_pending_password(
                continuation.selector(),
                continuation.bearer(),
                request.metadata.peer_ip,
            )
            .ok_or(ErrorCode::Internal)?;
            let context = pending_context(services.db, &pending).await?;
            if context.totp.is_some() {
                if !call.allow_second_factor {
                    return Err(ErrorCode::Forbidden);
                }
                let headers =
                    SessionHeaders::pending_password(&continuation, expires_at, call.rt.now())?;
                return Ok(SessionResponse::with_session(
                    PasswordReply::SecondFactorRequired,
                    headers,
                ));
            }
            drop(continuation);
            return Ok(complete(
                services.db,
                call,
                request,
                pending,
                context,
                Some(PasswordFactor::PasswordOnly),
            )
            .await?
            .map(|result| match result {
                CompletionReply::SignedIn => PasswordReply::SignedIn,
                CompletionReply::Paused { until } => PasswordReply::Paused { until },
            }));
        }
    };
    Ok(reply.into())
}

pub(super) async fn complete_password(
    services: &Services<'_, impl Db>,
    request: &AuthorizedRequest<'_>,
    (pending, context): (PendingPasswordPresentation, PendingPasswordContext),
    body: SecondFactorBody,
) -> Result<SessionResponse<CompletionReply>, ErrorCode> {
    let call = password_call(services)?;
    let factor = match body.method {
        FactorMethod::Totp => call
            .totp
            .verify_pending(&context, &body.code, call.rt.now())
            .map_err(|_| ErrorCode::Unavailable)?,
        FactorMethod::RecoveryCode => {
            recovery_code_hash(&body.code).map(PasswordFactor::RecoveryCode)
        }
    };
    drop(body);
    complete(services.db, call, request, pending, context, factor).await
}

async fn pending_context(
    db: &impl Db,
    pending: &PendingPasswordPresentation,
) -> Result<PendingPasswordContext, ErrorCode> {
    db.lookup_pending_password(pending)
        .await
        .map_err(|_| ErrorCode::Unavailable)?
        .ok_or(ErrorCode::Unauthenticated)
}

async fn complete(
    db: &impl Db,
    call: PasswordCall<'_>,
    request: &AuthorizedRequest<'_>,
    pending: PendingPasswordPresentation,
    context: PendingPasswordContext,
    factor: Option<PasswordFactor>,
) -> Result<SessionResponse<CompletionReply>, ErrorCode> {
    let request_id = DbRequest {
        id: request.metadata.id,
    };
    let Some(factor) = factor else {
        db.complete_password_sign_in(request_id, SignInAttempt::Rejected)
            .await
            .map_err(|_| ErrorCode::Unavailable)?;
        return Err(ErrorCode::Unauthenticated);
    };
    let session = call
        .cookies
        .prepare(context.user, request.metadata.web_session_client(), call.rt)
        .map_err(|_| ErrorCode::Unavailable)?;
    let outcome = db
        .complete_password_sign_in(
            request_id,
            SignInAttempt::Prepared {
                proof: PasswordCompletion { pending, factor },
                session: session.grant(),
            },
        )
        .await
        .map_err(|_| ErrorCode::Unavailable)?
        .value;
    match outcome {
        SignInOutcome::Granted(grant) => {
            let headers = session.issue(&grant, call.rt.now())?;
            let headers = if call.allow_second_factor {
                headers.clearing_pending_password()
            } else {
                headers
            };
            Ok(SessionResponse::with_session(
                CompletionReply::SignedIn,
                headers,
            ))
        }
        SignInOutcome::Rejected => Err(ErrorCode::Unauthenticated),
        SignInOutcome::PasswordPaused { until } => Ok(CompletionReply::Paused {
            until: until.as_unix_micros(),
        }
        .into()),
    }
}

fn password_call<'a>(services: &Services<'a, impl Db>) -> Result<PasswordCall<'a>, ErrorCode> {
    services.password.ok_or(ErrorCode::Unavailable)
}

#[cfg(test)]
pub(super) fn password_fixture(actor: &Actor) -> Replay<'_> {
    Replay {
        request: tests::request(
            actor,
            &[],
            br#"{"login":"unknown","password":"fixture"}"#,
            CsrfProof::MissingOrInvalid,
        ),
        resource: Resource::new(Target::SignIn(SignIn::Password)),
        visibility: None,
        database: tests::DatabaseFixture::Claimed,
    }
}

#[cfg(test)]
pub(super) fn factor_fixture(actor: &Actor) -> Replay<'_> {
    Replay {
        request: tests::request(
            actor,
            &[],
            br#"{"method":"totp","code":"000000"}"#,
            CsrfProof::MissingOrInvalid,
        ),
        resource: Resource::new(Target::SignIn(SignIn::SecondFactor)),
        visibility: None,
        database: tests::DatabaseFixture::Claimed,
    }
}
