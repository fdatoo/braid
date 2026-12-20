use braid_db::{PageLimit, WebSessionClient};
use braid_types::{
    Actor, AgentId, BraidComponent, DeployKeyId, ErrorCode, JobId, RequestId, SessionId, TokenId,
    UserId, WebSessionId,
};
use schemars::JsonSchema;
use serde::Serialize;
use std::{borrow::Cow, fmt, net::IpAddr};

/// Default size of a cursor page.
pub const DEFAULT_PAGE_SIZE: u16 = 50;
/// Largest page a list route can request or return.
pub const MAX_PAGE_SIZE: u16 = PageLimit::MAX;
/// Maximum decoded size of a cursor in UTF-8 bytes.
pub const MAX_CURSOR_BYTES: usize = 512;
/// Maximum size of an idempotency key in bytes.
pub const MAX_IDEMPOTENCY_KEY_BYTES: usize = 128;

/// A version from a strong decimal `If-Match` tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Version(u64);

impl Version {
    /// Use a version already decoded by a trusted ingress adapter.
    pub const fn new(version: u64) -> Self {
        Self(version)
    }

    /// The version to compare in the committing write, not in the loader.
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// A bounded, case-sensitive retry key. It is not a credential.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct IdempotencyKey<'a>(&'a str);

impl<'a> IdempotencyKey<'a> {
    /// Accept a single nonempty value without whitespace or commas.
    pub fn new(key: &'a str) -> Option<Self> {
        (!key.is_empty()
            && key.len() <= MAX_IDEMPOTENCY_KEY_BYTES
            && key.bytes().all(|b| b.is_ascii_graphic() && b != b','))
        .then_some(Self(key))
    }

    /// Exact key for the committing operation.
    pub fn as_str(self) -> &'a str {
        self.0
    }
}

impl fmt::Debug for IdempotencyKey<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("IdempotencyKey([redacted])")
    }
}

/// An actor and registered operation's namespace for a retry key. Match the
/// canonical mutation input too, including its target and expected version.
/// The owning transaction must persist the key and outcome with the mutation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IdempotencyScope<'a> {
    actor: RetryActor,
    operation: &'static str,
    key: IdempotencyKey<'a>,
}

impl<'a> IdempotencyScope<'a> {
    /// The stable identity of the authenticated actor, not its principal alone.
    pub fn actor(self) -> RetryActor {
        self.actor
    }

    /// Registered operation name; requests to distinct operations never share keys.
    pub fn operation(self) -> &'static str {
        self.operation
    }

    /// Exact caller key within this actor and operation.
    pub fn key(self) -> IdempotencyKey<'a> {
        self.key
    }
}

/// Stable, credential-specific identity used for retry scoping and admission.
/// Changing grants does not change the identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RetryActor {
    /// A signed-in user.
    User(UserId),
    /// A personal access token and the user it represents.
    Token(UserId, TokenId),
    /// An agent session, its agent and its principal.
    Session(SessionId, AgentId, UserId),
    /// A review session and its agent.
    Reviewer(SessionId, AgentId),
    /// A job lease.
    Job(JobId),
    /// A deploy key record.
    DeployKey(DeployKeyId),
    /// An internal Braid component.
    Braid(BraidComponent),
}

impl RetryActor {
    pub(crate) fn authenticated(actor: &Actor) -> Option<Self> {
        Some(match *actor {
            Actor::Anonymous => return None,
            Actor::User { user } => Self::User(user),
            Actor::Token { user, token, .. } => Self::Token(user, token),
            Actor::Session {
                session,
                agent,
                principal,
                ..
            } => Self::Session(session, agent, principal),
            Actor::Reviewer { session, agent, .. } => Self::Reviewer(session, agent),
            Actor::Job { job, .. } => Self::Job(job),
            Actor::DeployKey { key, .. } => Self::DeployKey(key),
            Actor::Braid { component } => Self::Braid(component),
        })
    }
}

/// The bounded list window requested by the client.
pub struct PageRequest<'a> {
    limit: PageLimit,
    cursor: Option<Cow<'a, str>>,
    filters: Vec<(&'static str, Cow<'a, str>)>,
}

impl<'a> PageRequest<'a> {
    /// Construct a bounded window from a decoded cursor and validated limit.
    pub fn new(limit: PageLimit, cursor: Option<Cow<'a, str>>) -> Result<Self, ErrorCode> {
        if cursor
            .as_deref()
            .is_some_and(|cursor| !valid_cursor(cursor))
        {
            return Err(ErrorCode::InvalidRequest);
        }
        Ok(Self {
            limit,
            cursor,
            filters: Vec::new(),
        })
    }

    /// Maximum number of rows to return.
    pub fn limit(&self) -> PageLimit {
        self.limit
    }

    /// Opaque continuation. The handler validates its domain meaning and
    /// applies live visibility to every returned row.
    pub fn cursor(&self) -> Option<&str> {
        self.cursor.as_deref()
    }

    pub(crate) fn with_filters(mut self, filters: Vec<(&'static str, Cow<'a, str>)>) -> Self {
        self.filters = filters;
        self
    }

    pub(crate) fn filter(&self, name: &str) -> Option<&str> {
        self.filters
            .iter()
            .find_map(|(key, value)| (*key == name).then_some(value.as_ref()))
    }

    /// Build a page after selecting rows in stable domain order.
    pub fn finish<T>(
        &self,
        items: Vec<T>,
        next_cursor: Option<String>,
    ) -> Result<Page<T>, ErrorCode> {
        let page = Page { items, next_cursor };
        self.check(&page)?;
        Ok(page)
    }

    pub(crate) fn check<T>(&self, page: &Page<T>) -> Result<(), ErrorCode> {
        if page.items.len() > usize::from(self.limit.get())
            || page
                .next_cursor
                .as_deref()
                .is_some_and(|s| !valid_cursor(s))
        {
            return Err(ErrorCode::Internal);
        }
        Ok(())
    }
}

fn valid_cursor(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_CURSOR_BYTES
        && !value.bytes().any(|b| b.is_ascii_control())
}

/// A bounded list response. `next_cursor` is `null` at the end of the list.
#[derive(Serialize, JsonSchema)]
pub struct Page<T> {
    items: Vec<T>,
    next_cursor: Option<String>,
}

/// Trusted ingress facts and validated transport options. No raw HTTP data
/// crosses this boundary.
#[derive(Clone, Copy)]
pub struct RequestMetadata<'a> {
    /// Server-generated correlation ID for logs and audit records.
    pub id: RequestId,
    /// TCP peer address, never inferred from a caller-supplied header.
    pub peer_ip: IpAddr,
    /// Bounded, untrusted browser description for display only.
    pub device_description: Option<&'a str>,
    /// Authenticated browser session selector, never taken from a request
    /// parameter. Use with the actor's user ID for owner-scoped operations.
    pub web_session: Option<WebSessionId>,
    /// Caller-supplied retry key on a write.
    pub idempotency_key: Option<IdempotencyKey<'a>>,
    /// Required expected version for an edit.
    pub if_match: Option<Version>,
    /// Requested window for a cursor-paged route.
    pub page: Option<&'a PageRequest<'a>>,
}

impl RequestMetadata<'_> {
    /// Builds display metadata for a web session using the accepted peer.
    pub fn web_session_client(&self) -> WebSessionClient {
        WebSessionClient::new(self.device_description.unwrap_or_default(), self.peer_ip)
    }
}

/// Facts provided to a handler only after live authorization.
pub struct AuthorizedRequest<'a> {
    /// The authenticated actor supplied by ingress.
    pub actor: &'a Actor,
    /// Request provenance and validated route options.
    pub metadata: RequestMetadata<'a>,
    pub(crate) operation: &'static str,
}

impl<'a> AuthorizedRequest<'a> {
    /// Scope the retry key to this exact authenticated actor and registered
    /// operation. Anonymous requests never share an HTTP-level retry scope;
    /// their domain operation must first establish a trusted subject.
    pub fn idempotency_scope(&self) -> Option<IdempotencyScope<'a>> {
        Some(IdempotencyScope {
            actor: RetryActor::authenticated(self.actor)?,
            operation: self.operation,
            key: self.metadata.idempotency_key?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use braid_types::{TokenScopes, UserId};
    use std::{collections::HashMap, net::Ipv4Addr};

    #[test]
    fn retry_scope_never_aliases_actors_credentials_or_operations() {
        let id: RequestId = "0194504a-0000-7000-8000-000000000001".parse().unwrap();
        let owner: UserId = UserId::from_bytes(*id.as_bytes()).unwrap();
        let other = "0194504a-0000-7000-8000-000000000002".parse().unwrap();
        let key = IdempotencyKey::new("same-key").unwrap();
        let metadata = RequestMetadata {
            id,
            peer_ip: Ipv4Addr::LOCALHOST.into(),
            device_description: None,
            web_session: None,
            idempotency_key: Some(key),
            if_match: None,
            page: None,
        };
        let user = Actor::User { user: owner };
        let unrelated = Actor::User { user: other };
        let token = Actor::Token {
            user: owner,
            token: TokenId::from_bytes(*id.as_bytes()).unwrap(),
            scopes: TokenScopes {
                scopes: Default::default(),
                repositories: None,
            },
        };
        let scope = |actor, operation, metadata| {
            AuthorizedRequest {
                actor,
                metadata,
                operation,
            }
            .idempotency_scope()
        };
        let original = scope(&user, "Edit", metadata).unwrap();
        let stored = HashMap::from([(original, "owner's committed result")]);
        let retry = RequestMetadata {
            id: "0194504a-0000-7000-8000-000000000003".parse().unwrap(),
            peer_ip: Ipv4Addr::new(192, 0, 2, 1).into(),
            ..metadata
        };
        assert_eq!(
            stored.get(&scope(&user, "Edit", retry).unwrap()),
            Some(&"owner's committed result")
        );
        for attempt in [
            scope(&unrelated, "Edit", metadata),
            scope(&token, "Edit", metadata),
            scope(&user, "Delete", metadata),
            scope(&Actor::Anonymous, "Edit", metadata),
        ] {
            assert!(attempt.and_then(|key| stored.get(&key)).is_none());
        }
        assert_eq!(scope(&Actor::Anonymous, "Edit", metadata), None);
        assert_eq!(
            scope(
                &user,
                "Edit",
                RequestMetadata {
                    idempotency_key: None,
                    ..metadata
                }
            ),
            None
        );
    }
}
