use super::*;
use crate::request_meta::{AuthorizedRequest, Page};
use braid_db::{DbError, Mutation, PageRequest, Request as DbRequest, WebSession};
use braid_types::UserId;
use std::net::IpAddr;

#[derive(Serialize, JsonSchema)]
pub(super) struct WebSessionView {
    id: WebSessionId,
    current: bool,
    /// Creation time in microseconds since the Unix epoch.
    created_at: i64,
    /// Exclusive expiry in microseconds since the Unix epoch.
    expires_at: i64,
    /// Last recorded use in microseconds since the Unix epoch, if known.
    last_used_at: Option<i64>,
    client: Option<WebSessionClientView>,
}

#[derive(Serialize, JsonSchema)]
struct WebSessionClientView {
    /// Untrusted browser description for display only.
    device_description: String,
    ip_address: IpAddr,
}

impl WebSessionView {
    fn for_viewer(session: WebSession, current: WebSessionId) -> Self {
        Self {
            id: session.id,
            current: session.id == current,
            created_at: session.created_at.as_unix_micros(),
            expires_at: session.expires_at.as_unix_micros(),
            last_used_at: session.last_used_at.map(|time| time.as_unix_micros()),
            client: session.client.map(|client| WebSessionClientView {
                device_description: client.device_description().into(),
                ip_address: client.ip_address(),
            }),
        }
    }
}

#[derive(Serialize, JsonSchema)]
pub(super) struct WebSessionRevocation {
    revoked: u64,
}

#[derive(Serialize, JsonSchema)]
pub(super) struct SessionCsrf {
    session_id: WebSessionId,
}

pub(super) async fn load_session_owner(
    _services: &Services<'_, impl Db>,
    ctx: &LoadContext<'_>,
    _body: &NoBody,
) -> Result<Option<Loaded<'static, UserId>>, ErrorCode> {
    let Actor::User { user } = *ctx.actor else {
        return Err(ErrorCode::Unauthenticated);
    };
    Ok(Some(Loaded {
        value: user,
        resource: Resource {
            principal: ctx.principal,
            ..Resource::new(Target::Account(user))
        },
        visibility: None,
    }))
}

pub(super) async fn load_session_target(
    services: &Services<'_, impl Db>,
    ctx: &LoadContext<'_>,
    body: &NoBody,
) -> Result<Option<Loaded<'static, WebSessionId>>, ErrorCode> {
    let Some(owner) = load_session_owner(services, ctx, body).await? else {
        return Ok(None);
    };
    let id = ctx
        .param("id")
        .and_then(|id| id.parse().ok())
        .ok_or(ErrorCode::InvalidRequest)?;
    // The writer finds this selector under the authenticated owner. Do not
    // resolve the selector globally or load mutable authority before commit.
    Ok(Some(Loaded {
        value: id,
        resource: owner.resource,
        visibility: owner.visibility,
    }))
}

pub(super) async fn list_web_sessions(
    services: &Services<'_, impl Db>,
    request: &AuthorizedRequest<'_>,
    owner: UserId,
    _body: NoBody,
) -> Result<Page<WebSessionView>, ErrorCode> {
    let current = current_session(request)?;
    let paging = request.metadata.page.ok_or(ErrorCode::InvalidRequest)?;
    let after = paging
        .cursor()
        .map(str::parse)
        .transpose()
        .map_err(|_| ErrorCode::InvalidRequest)?;
    let page = services
        .db
        .list_web_sessions(
            owner,
            PageRequest {
                after,
                limit: paging.limit(),
            },
        )
        .await
        .map_err(session_error)?;
    paging.finish(
        page.items
            .into_iter()
            .map(|session| WebSessionView::for_viewer(session, current))
            .collect(),
        page.next.map(|id| id.to_string()),
    )
}

pub(super) async fn revoke_web_session(
    services: &Services<'_, impl Db>,
    request: &AuthorizedRequest<'_>,
    target: WebSessionId,
    _body: NoBody,
) -> Result<WebSessionRevocation, ErrorCode> {
    services
        .db
        .revoke_web_session(mutation(request), current_session(request)?, target)
        .await
        .map_err(session_error)?;
    Ok(WebSessionRevocation { revoked: 1 })
}

pub(super) async fn revoke_other_web_sessions(
    services: &Services<'_, impl Db>,
    request: &AuthorizedRequest<'_>,
    _owner: UserId,
    _body: NoBody,
) -> Result<WebSessionRevocation, ErrorCode> {
    let committed = services
        .db
        .revoke_other_web_sessions(mutation(request), current_session(request)?)
        .await
        .map_err(current_session_error)?;
    Ok(WebSessionRevocation {
        revoked: committed.value,
    })
}

pub(super) async fn sign_out(
    services: &Services<'_, impl Db>,
    request: &AuthorizedRequest<'_>,
    _owner: UserId,
    _body: NoBody,
) -> Result<WebSessionRevocation, ErrorCode> {
    let current = current_session(request)?;
    services
        .db
        .revoke_web_session(mutation(request), current, current)
        .await
        .map_err(current_session_error)?;
    Ok(WebSessionRevocation { revoked: 1 })
}

pub(super) async fn read_session_csrf(
    _services: &Services<'_, impl Db>,
    request: &AuthorizedRequest<'_>,
    _owner: UserId,
    _body: NoBody,
) -> Result<SessionCsrf, ErrorCode> {
    Ok(SessionCsrf {
        session_id: current_session(request)?,
    })
}

fn current_session(request: &AuthorizedRequest<'_>) -> Result<WebSessionId, ErrorCode> {
    request
        .metadata
        .web_session
        .ok_or(ErrorCode::Unauthenticated)
}

fn mutation(request: &AuthorizedRequest<'_>) -> Mutation {
    Mutation {
        actor: request.actor.clone(),
        request: DbRequest {
            id: request.metadata.id,
        },
    }
}

fn session_error(error: DbError) -> ErrorCode {
    match error {
        DbError::NotFound => ErrorCode::NotFound,
        DbError::Storage(_) | DbError::CommitUnknown(_) => ErrorCode::Unavailable,
        _ => ErrorCode::Internal,
    }
}

fn current_session_error(error: DbError) -> ErrorCode {
    match error {
        DbError::NotFound => ErrorCode::Unauthenticated,
        other => session_error(other),
    }
}

#[cfg(test)]
pub(super) fn browser_session_fixture(actor: &Actor) -> Replay<'_> {
    let mut request = tests::request(
        actor,
        &[("id", tests::BROWSER_SESSION)],
        b"",
        CsrfProof::Verified,
    );
    request.metadata.web_session = Some(tests::BROWSER_SESSION.parse().unwrap());
    Replay {
        request,
        resource: Resource {
            principal: request.context.principal,
            ..Resource::new(Target::Account(tests::principal().user))
        },
        visibility: None,
        database: tests::DatabaseFixture::Claimed,
    }
}
