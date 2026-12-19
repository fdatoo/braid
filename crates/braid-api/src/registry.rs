#[cfg(test)]
#[path = "tests.rs"]
mod tests;

use crate::route_macro;
use braid_authz::{Action, Decision, Principal, Resource, Target, decide, visible_result};
use braid_db::Db;
use braid_types::{Actor, ErrorCode};
use serde::Serialize;
use std::time::Duration;

/// HTTP methods supported by the route table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// GET.
    Get,
    /// HEAD.
    Head,
    /// OPTIONS.
    Options,
    /// POST.
    Post,
    /// PUT.
    Put,
    /// PATCH.
    Patch,
    /// DELETE.
    Delete,
}

/// Which rate-limit policy the transport applies before entering the route.
/// The transport also applies stricter limits to unauthenticated requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateLimit {
    /// Ordinary API requests.
    Standard,
    /// Cheap infrastructure probes.
    Health,
}

/// CSRF policy recorded in the route declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CsrfPolicy {
    /// An HTTP safe method. The handler must not mutate user-visible state.
    SafeMethod,
    /// A verified CSRF token is required.
    Required,
    /// The declaration documents the protection used instead.
    Exempt(&'static str),
}

impl CsrfPolicy {
    const fn for_method(method: Method, exemption: Option<&'static str>) -> Self {
        match method {
            Method::Get | Method::Head | Method::Options => {
                assert!(
                    exemption.is_none(),
                    "safe methods do not need a CSRF exemption"
                );
                Self::SafeMethod
            }
            Method::Post | Method::Put | Method::Patch | Method::Delete => match exemption {
                Some(reason) => {
                    assert!(
                        !reason.trim_ascii().is_empty(),
                        "a CSRF exemption needs a reason"
                    );
                    Self::Exempt(reason)
                }
                None => Self::Required,
            },
        }
    }
}

/// Result of CSRF verification at the trusted transport boundary. A present
/// but unverified token is not proof. The route never infers an exemption
/// from the caller's kind of credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CsrfProof {
    /// No valid proof for this request.
    MissingOrInvalid,
    /// The transport verifier accepted the token for this request.
    Verified,
}

/// The authenticated identity and decoded captures for a matched route.
#[derive(Clone, Copy)]
pub struct LoadContext<'a> {
    /// An authenticated actor, or anonymous if no credential was supplied.
    pub actor: &'a Actor,
    /// The enabled principal loaded by authentication, when available.
    /// Resource loaders can acquire additional live access facts.
    pub principal: Option<Principal>,
    /// Named path captures from the matched template.
    pub params: &'a [(&'a str, &'a str)],
}

impl<'a> LoadContext<'a> {
    /// Return a decoded capture by name. Loaders still validate domain IDs
    /// and load child rows using the already loaded parent.
    pub fn param(&self, name: &str) -> Option<&'a str> {
        self.params
            .iter()
            .find_map(|&(key, value)| (key == name).then_some(value))
    }
}

/// Input from a trusted transport after matching a route and authenticating.
#[derive(Clone, Copy)]
pub struct Request<'a> {
    /// Trusted authentication results and untrusted path captures.
    pub context: LoadContext<'a>,
    /// The buffered body. The transport must cap the stream while reading.
    pub body: &'a [u8],
    /// Trusted CSRF verifier output.
    pub csrf: CsrfProof,
}

/// Application dependencies shared by route loaders and authorized handlers.
/// The transport injects a concrete backend implementing the async `Db` port.
pub struct Services<'a, D: Db> {
    /// Database port used by this request.
    pub db: &'a D,
}

/// Registration data shared by the transport and API schema generation.
pub struct RouteSpec {
    /// The exact method matched by the transport.
    pub method: Method,
    /// The full route template, including the `/api/v1` prefix for API routes.
    pub path: &'static str,
    /// The authorization action; `braid_authz` owns its scope mapping.
    pub action: Action,
    /// Rate-limit class to apply before dispatch.
    pub rate: RateLimit,
    /// Time budget to enforce at the transport.
    pub deadline: Duration,
    /// Maximum request body size in bytes, including for streamed reads.
    pub body_cap: usize,
    /// CSRF policy derived from the method and any declared exemption reason.
    pub csrf: CsrfPolicy,
    /// Rust JSON body type name, or `None` for an empty body.
    pub request_type: Option<fn() -> &'static str>,
    /// Rust JSON success response type name.
    pub response_type: fn() -> &'static str,
}

fn check_request(spec: &RouteSpec, request: &Request<'_>) -> Result<(), ErrorCode> {
    if request.body.len() > spec.body_cap {
        return Err(ErrorCode::PayloadTooLarge);
    }
    if spec.csrf == CsrfPolicy::Required && request.csrf != CsrfProof::Verified {
        return Err(ErrorCode::Forbidden);
    }
    Ok(())
}

/// A loaded domain value and the trusted facts from the same lookup. For a
/// concealable resource, supply the read action and facts for the narrowest
/// visibility boundary. Use `None` only for a target whose existence is public.
struct Loaded<'a, T> {
    value: T,
    resource: Resource<'a>,
    visibility: Option<(Action, Resource<'a>)>,
}

fn authorize<T>(actor: &Actor, action: Action, loaded: &Loaded<'_, T>) -> Result<(), ErrorCode> {
    match decide(actor, action, &loaded.resource) {
        Decision::Allow => Ok(()),
        Decision::Deny => {
            let read = loaded
                .visibility
                .map_or(Decision::Allow, |(action, resource)| {
                    decide(actor, action, &resource)
                });
            visible_result(Some(Decision::Deny), read)
        }
    }
}

struct NoBody;

#[cfg(test)]
struct Replay<'a> {
    request: Request<'a>,
    resource: Resource<'a>,
    visibility: Option<(Action, Resource<'a>)>,
    database: tests::DatabaseFixture,
}

#[derive(Serialize)]
struct Health {
    ok: bool,
}

async fn load_instance(
    _services: &Services<'_, impl Db>,
    ctx: &LoadContext<'_>,
    _body: &NoBody,
) -> Result<Option<Loaded<'static, ()>>, ErrorCode> {
    Ok(Some(Loaded {
        value: (),
        resource: Resource {
            principal: ctx.principal,
            ..Resource::new(Target::Instance)
        },
        visibility: None,
    }))
}

async fn health(
    _services: &Services<'_, impl Db>,
    _actor: &Actor,
    _instance: (),
    _body: NoBody,
) -> Result<Health, ErrorCode> {
    Ok(Health { ok: true })
}

#[cfg(test)]
fn health_fixture(actor: &Actor) -> Replay<'_> {
    let request = tests::request(actor, &[], b"", CsrfProof::MissingOrInvalid);
    Replay {
        request,
        resource: Resource {
            principal: request.context.principal,
            ..Resource::new(Target::Instance)
        },
        visibility: None,
        database: tests::DatabaseFixture::Empty,
    }
}

route_macro::routes! {
    Health {
        Get "/healthz";
        action: Action::HealthRead,
        load: instance = load_instance,
        body: empty,
        response: Health,
        rate: RateLimit::Health,
        deadline: Duration::from_secs(1),
        body_cap: 0,
        handle: health,
        replay: health_fixture,
    }
    #[cfg(test)]
    TestEdit {
        Patch tests::COMMENT_PATH;
        action: Action::CommentManage,
        load: repo = tests::load_repo,
        child: comment(repo) = tests::load_comment,
        body: json(tests::CommentEdit),
        response: tests::CommentView,
        rate: RateLimit::Standard,
        deadline: Duration::from_secs(1),
        body_cap: 32,
        handle: tests::edit,
        replay: tests::edit_fixture,
    }
    #[cfg(test)]
    TestExempt {
        Post "/fixture/non-browser";
        action: Action::CommentManage,
        load: repo = tests::load_repo,
        child: comment(repo) = tests::load_comment,
        body: json(tests::CommentEdit),
        response: tests::CommentView,
        rate: RateLimit::Standard,
        deadline: Duration::from_secs(1),
        body_cap: 32,
        csrf_exempt: "Fixture for a separately authenticated, cookie-free protocol",
        handle: tests::edit,
        replay: tests::edit_fixture,
    }
    #[cfg(test)]
    TestDb {
        Post tests::DB_PATH;
        action: Action::InstanceSettingsWrite,
        load: instance = tests::load_claimed_instance,
        body: empty,
        response: i64,
        rate: RateLimit::Standard,
        deadline: Duration::from_secs(1),
        body_cap: 0,
        handle: tests::invalidate_instance,
        replay: tests::db_fixture,
    }
}
