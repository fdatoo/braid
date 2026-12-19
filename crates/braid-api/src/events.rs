use crate::{
    registry::{LoadContext, Loaded, NoBody, Services},
    request_meta::AuthorizedRequest,
};
use braid_authz::{Resource, Target};
use braid_db::Db;
use braid_outbox::live::{Cursor, Live, Stream, StreamId};
use braid_types::{Actor, ErrorCode, RequestId, UserId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub(crate) struct Call<'a> {
    pub(crate) live: &'a Live,
    pub(crate) cursor: Cursor,
}

/// The JSON data of a named SSE frame. The SSE envelope carries the name and ID.
#[derive(Serialize, JsonSchema)]
#[serde(untagged)]
pub(crate) enum EventPayload {
    Stream {
        stream_id: RequestId,
    },
    Change {
        resource_key: String,
        kind: EventKind,
        sequence: String,
    },
    Refetch {
        reason: RefetchReason,
    },
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum EventKind {
    AccountChanged,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RefetchReason {
    CursorExpired,
}

#[derive(Clone, Copy, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Topic {
    Account,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EventTopics {
    #[schemars(length(max = 1))]
    topics: Vec<Topic>,
}

pub(crate) async fn load_viewer(
    _services: &Services<'_, impl Db>,
    ctx: &LoadContext<'_>,
    _body: &NoBody,
) -> Result<Option<Loaded<'static, UserId>>, ErrorCode> {
    let Actor::User { user } = *ctx.actor else {
        return Err(ErrorCode::Unauthenticated);
    };
    Ok(Some(viewer(ctx, user, user)))
}

pub(crate) async fn load_subscription(
    _services: &Services<'_, impl Db>,
    ctx: &LoadContext<'_>,
    _body: &EventTopics,
) -> Result<Option<Loaded<'static, (UserId, StreamId)>>, ErrorCode> {
    let Actor::User { user } = *ctx.actor else {
        return Err(ErrorCode::Unauthenticated);
    };
    let id: RequestId = ctx
        .param("stream_id")
        .and_then(|id| id.parse().ok())
        .ok_or(ErrorCode::NotFound)?;
    Ok(Some(viewer(ctx, user, (user, id.into()))))
}

fn viewer<T>(ctx: &LoadContext<'_>, user: UserId, value: T) -> Loaded<'static, T> {
    Loaded {
        value,
        resource: Resource {
            principal: ctx.principal,
            ..Resource::new(Target::Account(user))
        },
        visibility: None,
    }
}

pub(crate) async fn open(
    services: &Services<'_, impl Db>,
    request: &AuthorizedRequest<'_>,
    user: UserId,
    _body: NoBody,
    events: Call<'_>,
) -> Result<Stream, ErrorCode> {
    events
        .live
        .open(services.db, request.metadata.id.into(), user, events.cursor)
        .await
}

pub(crate) async fn replace(
    _services: &Services<'_, impl Db>,
    _request: &AuthorizedRequest<'_>,
    (user, id): (UserId, StreamId),
    body: EventTopics,
    events: Call<'_>,
) -> Result<EventTopics, ErrorCode> {
    let account = match body.topics.as_slice() {
        [] => false,
        [Topic::Account] => true,
        _ => return Err(ErrorCode::InvalidRequest),
    };
    events.live.replace(user, id, account)?;
    Ok(body)
}
