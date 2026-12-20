use super::{
    FirstRunSetup, SetupClaimBody, SetupError, SetupPasswordHasher, SetupToken, SetupTokenBody,
    verify_setup_token,
};
use crate::{
    LoadContext, Services, SessionResponse,
    http::{SessionCookies, SessionHeaders},
    registry::Loaded,
    request_meta::AuthorizedRequest,
};
use braid_authz::{Resource, Setup, Target};
use braid_db::{Db, Request, WebSessionClient};
use braid_rt::Runtime;
use braid_types::ErrorCode;
use schemars::JsonSchema;
use serde::Serialize;
use std::pin::Pin;

pub(crate) trait ClaimService<D>: Send + Sync {
    fn claim<'a>(
        &'a self,
        db: &'a D,
        request: Request,
        client: WebSessionClient,
        body: SetupClaimBody,
    ) -> Pin<Box<dyn Future<Output = Result<SessionHeaders, ErrorCode>> + Send + 'a>>;
}

pub(crate) struct SetupService<R, H> {
    runtime: R,
    hasher: H,
    setup: FirstRunSetup,
}

impl<R, H> SetupService<R, H> {
    pub(crate) fn new(runtime: R, hasher: H, cookies: SessionCookies) -> Self {
        Self {
            runtime,
            hasher,
            setup: FirstRunSetup::new(cookies),
        }
    }
}

impl<D: Db, R: Runtime, H: SetupPasswordHasher> ClaimService<D> for SetupService<R, H> {
    fn claim<'a>(
        &'a self,
        db: &'a D,
        request: Request,
        client: WebSessionClient,
        body: SetupClaimBody,
    ) -> Pin<Box<dyn Future<Output = Result<SessionHeaders, ErrorCode>> + Send + 'a>> {
        Box::pin(async move {
            let grant = self
                .setup
                .claim(db, &self.runtime, &self.hasher, request, client, body)
                .await
                .map_err(api_error)?;
            grant.issue(self.runtime.now())
        })
    }
}

#[derive(Serialize, JsonSchema)]
pub(crate) struct Accepted {
    ok: bool,
}

pub(crate) async fn load_token(
    services: &Services<'_, impl Db>,
    _ctx: &LoadContext<'_>,
    body: &SetupTokenBody,
) -> Result<Option<Loaded<'static, ()>>, ErrorCode> {
    load(services.db, &body.token).await
}

pub(crate) async fn load_claim(
    services: &Services<'_, impl Db>,
    _ctx: &LoadContext<'_>,
    body: &SetupClaimBody,
) -> Result<Option<Loaded<'static, ()>>, ErrorCode> {
    load(services.db, body.token()).await
}

async fn load(db: &impl Db, token: &SetupToken) -> Result<Option<Loaded<'static, ()>>, ErrorCode> {
    verify_setup_token(db, token).await.map_err(api_error)?;
    Ok(Some(Loaded {
        value: (),
        resource: Resource::new(Target::Setup(Setup::FreshWithToken)),
        visibility: None,
    }))
}

pub(crate) async fn validate(
    _services: &Services<'_, impl Db>,
    _request: &AuthorizedRequest<'_>,
    _instance: (),
    _body: SetupTokenBody,
) -> Result<Accepted, ErrorCode> {
    Ok(Accepted { ok: true })
}

pub(crate) async fn claim(
    services: &Services<'_, impl Db>,
    request: &AuthorizedRequest<'_>,
    _instance: (),
    body: SetupClaimBody,
) -> Result<SessionResponse<Accepted>, ErrorCode> {
    let session = services
        .setup
        .ok_or(ErrorCode::Unavailable)?
        .claim(
            services.db,
            Request {
                id: request.metadata.id,
            },
            request.metadata.web_session_client(),
            body,
        )
        .await?;
    Ok(SessionResponse::with_session(
        Accepted { ok: true },
        session,
    ))
}

pub(crate) fn api_error(error: SetupError) -> ErrorCode {
    match error {
        SetupError::NotFound => ErrorCode::NotFound,
        SetupError::TokenRejected => ErrorCode::Forbidden,
        SetupError::Busy | SetupError::Database(_) | SetupError::PasswordWorker(_) => {
            ErrorCode::Unavailable
        }
        SetupError::InvalidOrigin
        | SetupError::Entropy(_)
        | SetupError::Identifier(_)
        | SetupError::SessionPreparation(_) => ErrorCode::Internal,
    }
}
