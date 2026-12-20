#[path = "registry/audit.rs"]
mod audit;
pub use audit::AuditEntryView;
#[cfg(test)]
#[path = "tests.rs"]
pub(crate) mod tests;

use crate::{http::SessionHeaders, request_meta::RequestMetadata, route_macro};
use braid_authz::{Action, Decision, Principal, Resource, Target, decide, visible_result};
use braid_db::Db;
use braid_outbox::live::Stream;
use braid_types::{Actor, ErrorCode, WebSessionId};
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::Serialize;
use std::{pin::Pin, time::Duration};

#[path = "registry/browser_sessions.rs"]
mod browser_sessions;
use browser_sessions::*;

#[path = "registry/password_routes.rs"]
pub(crate) mod password_routes;
use password_routes::*;

#[path = "registry/instance_settings.rs"]
mod instance_settings;

#[path = "registry/totp_routes.rs"]
pub(crate) mod totp_routes;
use totp_routes::*;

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

impl Method {
    pub(crate) const fn is_safe(self) -> bool {
        matches!(self, Self::Get | Self::Head | Self::Options)
    }
}

/// Which rate-limit policy the transport applies before entering the route.
/// The transport also applies stricter limits to unauthenticated requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateLimit {
    /// Ordinary API operations that do not use another class.
    Standard,
    /// Reads with a larger authenticated request budget.
    Read,
    /// Instance setup requests, gated by address before verification.
    Setup,
    /// Sign-in requests, gated by address before verification.
    SignIn,
    /// Cheap infrastructure probes.
    Health,
}

/// Credential requirements published for API consumers. Dispatch always
/// applies the declared action to the live resource, even on public routes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Authentication {
    /// No standard credential is needed to start the operation.
    Public,
    /// Anonymous access depends on the resource's visibility.
    Optional,
    /// A credential is required in addition to live authorization.
    Required,
    /// A verified, live browser session is required. Bearer and agent
    /// credentials cannot manage browser sessions.
    WebSession,
    /// The first-run token is required in the JSON body, not in a browser session.
    SetupToken,
    /// An anonymous browser request from the trusted listener origin.
    PasswordSignIn,
    /// A same-origin request presenting a live password continuation cookie.
    PasswordContinuation,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BrowserReply {
    None,
    Csrf,
    ClearCookie,
}

impl BrowserReply {
    const fn checked(self, auth: Authentication, method: Method) -> Self {
        match self {
            Self::None => {}
            Self::Csrf => assert!(matches!(auth, Authentication::WebSession) && method.is_safe()),
            Self::ClearCookie => {
                assert!(matches!(auth, Authentication::WebSession) && !method.is_safe())
            }
        }
        self
    }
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
    /// Correlation, source and validated request controls.
    pub metadata: RequestMetadata<'a>,
}

/// Application dependencies shared by route loaders and authorized handlers.
/// The transport injects a concrete backend implementing the async `Db` port.
pub struct Services<'a, D: Db> {
    /// Database port used by this request.
    pub db: &'a D,
    readiness: Option<&'a dyn ReadinessProbe<D>>,
    pub(crate) password: Option<PasswordCall<'a>>,
    pub(crate) enrollment: Option<EnrollmentCall<'a>>,
    pub(crate) setup: Option<&'a dyn crate::setup::routes::ClaimService<D>>,
}

/// Live infrastructure checks used by the public readiness route. Details
/// of a failure stay in the adapter; the route exposes only availability.
pub trait ReadinessProbe<D>: Send + Sync {
    /// Checks the dependencies of this database-backed service.
    fn ready<'a>(&'a self, db: &'a D) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>>;
}

impl<'a, D: Db> Services<'a, D> {
    /// Constructs services with no readiness provider. Readiness fails closed.
    pub fn new(db: &'a D) -> Self {
        Self {
            db,
            readiness: None,
            password: None,
            enrollment: None,
            setup: None,
        }
    }

    /// Provides the live readiness check for this transport.
    pub fn with_readiness(mut self, readiness: Option<&'a dyn ReadinessProbe<D>>) -> Self {
        self.readiness = readiness;
        self
    }

    pub(crate) fn for_request<'r>(
        &'r self,
        password: Option<PasswordCall<'r>>,
        enrollment: Option<EnrollmentCall<'r>>,
    ) -> Services<'r, D> {
        Services {
            password,
            enrollment,
            ..*self
        }
    }
}

/// A typed JSON reply that may issue or clear the browser session cookie.
/// Handlers without session effects can return their JSON type directly.
pub struct SessionResponse<T> {
    body: T,
    session: Option<SessionHeaders>,
}

impl<T> SessionResponse<T> {
    /// Attaches the issued or cleared session to a successful response.
    pub fn with_session(body: T, session: SessionHeaders) -> Self {
        Self {
            body,
            session: Some(session),
        }
    }

    pub(crate) fn map<U>(self, map: impl FnOnce(T) -> U) -> SessionResponse<U> {
        SessionResponse {
            body: map(self.body),
            session: self.session,
        }
    }

    pub(crate) fn encode(self) -> Result<RouteResponse, ErrorCode>
    where
        T: Serialize,
    {
        Ok(RouteResponse {
            body: serde_json::to_vec(&self.body).map_err(|_| ErrorCode::Internal)?,
            session: self.session,
        })
    }
}

impl<T> From<T> for SessionResponse<T> {
    fn from(body: T) -> Self {
        Self {
            body,
            session: None,
        }
    }
}

/// A successful registered route result before HTTP framing.
pub struct RouteResponse {
    pub(crate) body: Vec<u8>,
    pub(crate) session: Option<SessionHeaders>,
}

impl RouteResponse {
    /// Serialized response body. Session credentials travel only in headers.
    pub fn json(&self) -> &[u8] {
        &self.body
    }
}

/// Registration data shared by the transport and API schema generation.
pub struct RouteSpec {
    pub(crate) operation_id: &'static str,
    pub(crate) browser_reply: BrowserReply,
    pub(crate) secure_browser_write: bool,
    /// The exact method matched by the transport.
    pub method: Method,
    /// The full route template, including the `/api/v1` prefix for API routes.
    pub path: &'static str,
    /// The authorization action; `braid_authz` owns its scope mapping.
    pub action: Action,
    /// When clients need standard credentials to call this operation.
    pub authentication: Authentication,
    /// Rate-limit class to apply before dispatch.
    pub rate: RateLimit,
    /// Time budget to enforce at the transport.
    pub deadline: Duration,
    /// Maximum request body size in bytes, including for streamed reads.
    pub body_cap: usize,
    /// CSRF policy derived from the method and any declared exemption reason.
    pub csrf: CsrfPolicy,
    /// The operation consumes bounded `cursor` and `limit` query parameters.
    pub cursor_paged: bool,
    pub(crate) filters: &'static [PageFilter],
    /// The operation requires a version in `If-Match`.
    pub requires_if_match: bool,
    /// The response is a server-sent event stream, not a JSON document.
    pub server_sent_events: bool,
    pub(crate) issues_session: bool,
    /// Rust JSON body type name, or `None` for an empty body.
    pub request_type: Option<fn() -> &'static str>,
    pub(crate) request_schema: Option<fn(&mut SchemaGenerator) -> Schema>,
    pub(crate) response_schema: fn(&mut SchemaGenerator) -> Schema,
}

/// A route's extra query parameter on a bounded page request.
pub(crate) struct PageFilter {
    pub(crate) name: &'static str,
    pub(crate) description: &'static str,
    pub(crate) schema: fn() -> serde_json::Value,
}

fn check_request(spec: &RouteSpec, request: &Request<'_>) -> Result<(), ErrorCode> {
    require_credentials(spec, request.context.actor, request.metadata.web_session)?;
    if request.body.len() > spec.body_cap {
        return Err(ErrorCode::PayloadTooLarge);
    }
    if spec.csrf == CsrfPolicy::Required && request.csrf != CsrfProof::Verified {
        return Err(ErrorCode::Forbidden);
    }
    let metadata = request.metadata;
    if spec.requires_if_match != metadata.if_match.is_some()
        || spec.cursor_paged != metadata.page.is_some()
        || (spec.method.is_safe() && metadata.idempotency_key.is_some())
    {
        return Err(ErrorCode::InvalidRequest);
    }
    Ok(())
}

pub(crate) fn require_credentials(
    spec: &RouteSpec,
    actor: &Actor,
    web_session: Option<WebSessionId>,
) -> Result<(), ErrorCode> {
    match spec.authentication {
        Authentication::Required if *actor == Actor::Anonymous => Err(ErrorCode::Unauthenticated),
        Authentication::WebSession
            if !matches!(actor, Actor::User { .. }) || web_session.is_none() =>
        {
            Err(ErrorCode::Unauthenticated)
        }
        _ => Ok(()),
    }
}

pub(crate) enum Reply {
    Json(RouteResponse),
    Events(Stream),
}

/// A loaded domain value and the trusted facts from the same lookup. For a
/// concealable resource, supply the read action and facts for the narrowest
/// visibility boundary. Use `None` only for a target whose existence is public.
pub(crate) struct Loaded<'a, T> {
    pub(crate) value: T,
    pub(crate) resource: Resource<'a>,
    pub(crate) visibility: Option<(Action, Resource<'a>)>,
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

pub(crate) struct NoBody;

#[cfg(test)]
struct Replay<'a> {
    request: Request<'a>,
    resource: Resource<'a>,
    visibility: Option<(Action, Resource<'a>)>,
    database: tests::DatabaseFixture,
}

#[derive(Serialize, JsonSchema)]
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
    _request: &crate::request_meta::AuthorizedRequest<'_>,
    _instance: (),
    _body: NoBody,
) -> Result<Health, ErrorCode> {
    Ok(Health { ok: true })
}

async fn readiness<D: Db>(
    services: &Services<'_, D>,
    _request: &crate::request_meta::AuthorizedRequest<'_>,
    _instance: (),
    _body: NoBody,
) -> Result<Health, ErrorCode> {
    match services.readiness {
        Some(probe) if probe.ready(services.db).await => Ok(Health { ok: true }),
        _ => Err(ErrorCode::Unavailable),
    }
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
        auth: Authentication::Public,
        load: instance = load_instance,
        body: empty,
        response: Health,
        rate: RateLimit::Health,
        deadline: Duration::from_secs(1),
        body_cap: 0,
        handle: health,
        replay: health_fixture,
    }
    OpenEvents {
        Get "/api/v1/events";
        action: Action::EventsRead,
        auth: Authentication::WebSession,
        load: viewer = crate::events::load_viewer,
        body: empty,
        response: crate::events::EventPayload,
        stream: Stream,
        rate: RateLimit::Standard,
        deadline: Duration::from_secs(2),
        body_cap: 0,
        handle: crate::events::open,
        event_service: events,
        replay: tests::open_events_fixture,
    }
    ReplaceEventTopics {
        Post "/api/v1/events/{stream_id}/topics";
        action: Action::EventsRead,
        auth: Authentication::WebSession,
        load: viewer = crate::events::load_subscription,
        body: json(crate::events::EventTopics),
        response: crate::events::EventTopics,
        rate: RateLimit::Standard,
        deadline: Duration::from_secs(2),
        body_cap: 128,
        handle: crate::events::replace,
        event_service: events,
        replay: tests::replace_topics_fixture,
    }
    Ready {
        Get "/readyz";
        action: Action::HealthRead,
        auth: Authentication::Public,
        load: instance = load_instance,
        body: empty,
        response: Health,
        rate: RateLimit::Health,
        deadline: Duration::from_secs(1),
        body_cap: 0,
        handle: readiness,
        replay: health_fixture,
    }
    SignInPassword {
        Post "/api/v1/auth/sign-in/password";
        action: Action::LoginPassword,
        auth: Authentication::PasswordSignIn,
        load: instance = load_password,
        body: json(crate::identity::PasswordSignInBody),
        response: PasswordReply,
        rate: RateLimit::SignIn,
        deadline: Duration::from_secs(5),
        body_cap: crate::identity::PasswordSignInBody::MAX_BODY_BYTES,
        csrf_exempt: "No web session yet. Requires the trusted startup Origin and an exact JSON body.",
        handle: sign_in_password,
        replay: password_fixture,
    }
    CompletePasswordSignIn {
        Post "/api/v1/auth/sign-in/password/complete";
        action: Action::LoginSecondFactor,
        auth: Authentication::PasswordContinuation,
        load: pending = load_second_factor,
        body: json(SecondFactorBody),
        response: CompletionReply,
        rate: RateLimit::SignIn,
        deadline: Duration::from_secs(5),
        body_cap: 1024,
        csrf_exempt: "No web session yet. Requires the configured HTTPS Origin, the Strict continuation cookie and an exact JSON body.",
        handle: complete_password,
        replay: factor_fixture,
    }
    StartTotpEnrollment {
        Post "/api/v1/account/totp/start";
        action: Action::SecondFactorWrite,
        auth: Authentication::WebSession,
        load: enrollment = load_totp_owner,
        body: empty,
        response: TotpStartReply,
        rate: RateLimit::Standard,
        deadline: Duration::from_secs(3),
        body_cap: 0,
        secure_browser_write: true,
        handle: start_totp,
        replay: browser_session_fixture,
    }
    ConfirmTotpEnrollment {
        Post "/api/v1/account/totp/confirm";
        action: Action::SecondFactorWrite,
        auth: Authentication::WebSession,
        load: enrollment = load_totp_owner,
        body: json(TotpConfirmBody),
        response: TotpConfirmReply,
        rate: RateLimit::Standard,
        deadline: Duration::from_secs(3),
        body_cap: 128,
        secure_browser_write: true,
        handle: confirm_totp,
        replay: totp_confirm_fixture,
    }
    ListWebSessions {
        Get "/api/v1/account/sessions";
        action: Action::AccountRead,
        auth: Authentication::WebSession,
        load: owner = load_session_owner,
        body: empty,
        response: crate::request_meta::Page<WebSessionView>,
        rate: RateLimit::Read,
        deadline: Duration::from_secs(3),
        body_cap: 0,
        pagination: cursor,
        handle: list_web_sessions,
        replay: browser_session_fixture,
    }
    RevokeWebSession {
        Delete "/api/v1/account/sessions/{id}";
        action: Action::WebSessionRevoke,
        auth: Authentication::WebSession,
        load: session = load_session_target,
        body: empty,
        response: WebSessionRevocation,
        rate: RateLimit::Standard,
        deadline: Duration::from_secs(3),
        body_cap: 0,
        handle: revoke_web_session,
        replay: browser_session_fixture,
    }
    RevokeOtherWebSessions {
        Post "/api/v1/account/sessions/revoke-others";
        action: Action::WebSessionRevoke,
        auth: Authentication::WebSession,
        load: owner = load_session_owner,
        body: empty,
        response: WebSessionRevocation,
        rate: RateLimit::Standard,
        deadline: Duration::from_secs(3),
        body_cap: 0,
        handle: revoke_other_web_sessions,
        replay: browser_session_fixture,
    }
    SignOut {
        Post "/api/v1/auth/sign-out";
        action: Action::SignOut,
        auth: Authentication::WebSession,
        load: owner = load_session_owner,
        body: empty,
        response: WebSessionRevocation,
        rate: RateLimit::Standard,
        deadline: Duration::from_secs(3),
        body_cap: 0,
        browser_reply: ClearCookie,
        handle: sign_out,
        replay: browser_session_fixture,
    }
    ReadSessionCsrf {
        Get "/api/v1/auth/csrf";
        action: Action::AccountRead,
        auth: Authentication::WebSession,
        load: owner = load_session_owner,
        body: empty,
        response: SessionCsrf,
        rate: RateLimit::Read,
        deadline: Duration::from_secs(3),
        body_cap: 0,
        browser_reply: Csrf,
        handle: read_session_csrf,
        replay: browser_session_fixture,
    }
    AdminAudit {
        Get "/api/v1/admin/audit";
        action: Action::AuditRead,
        auth: Authentication::Required,
        load: instance = load_instance,
        body: empty,
        response: crate::request_meta::Page<audit::AuditEntryView>,
        rate: RateLimit::Standard,
        deadline: Duration::from_secs(1),
        body_cap: 0,
        pagination: cursor,
        filters: audit::FILTERS,
        handle: audit::read,
        replay: audit::replay,
    }
    ValidateSetupToken {
        Post "/api/v1/setup/validate";
        action: Action::SetupRead,
        auth: Authentication::SetupToken,
        load: instance = crate::setup::routes::load_token,
        body: json(crate::setup::SetupTokenBody),
        response: crate::setup::routes::Accepted,
        rate: RateLimit::Setup,
        deadline: Duration::from_secs(2),
        body_cap: crate::setup::SetupTokenBody::MAX_BODY_BYTES,
        csrf_exempt: "First-run setup has no browser session and requires a token in the JSON body",
        handle: crate::setup::routes::validate,
        replay: tests::validate_setup_fixture,
    }
    ClaimSetup {
        Post "/api/v1/setup/claim";
        action: Action::SetupComplete,
        auth: Authentication::SetupToken,
        load: instance = crate::setup::routes::load_claim,
        body: json(crate::setup::SetupClaimBody),
        response: crate::setup::routes::Accepted,
        session: issue,
        rate: RateLimit::Setup,
        deadline: Duration::from_secs(5),
        body_cap: crate::setup::SetupClaimBody::MAX_BODY_BYTES,
        csrf_exempt: "First-run setup has no browser session and requires a token in the JSON body",
        handle: crate::setup::routes::claim,
        replay: tests::claim_setup_fixture,
    }
    ReadInstanceSettings {
        Get "/api/v1/admin/settings";
        action: Action::InstanceSettingsRead,
        auth: Authentication::WebSession,
        load: instance = load_instance,
        body: empty,
        response: instance_settings::InstanceSettingsView,
        rate: RateLimit::Read,
        deadline: Duration::from_secs(3),
        body_cap: 0,
        handle: instance_settings::read,
        replay: instance_settings::read_fixture,
    }
    SaveInstanceSettings {
        Put "/api/v1/admin/settings";
        action: Action::InstanceSettingsWrite,
        auth: Authentication::WebSession,
        load: instance = instance_settings::load_for_save,
        body: json(instance_settings::InstanceAddresses),
        response: instance_settings::InstanceSettingsView,
        rate: RateLimit::Standard,
        deadline: Duration::from_secs(3),
        body_cap: instance_settings::InstanceAddresses::BODY_CAP,
        precondition: if_match,
        handle: instance_settings::save,
        replay: instance_settings::save_fixture,
    }
    #[cfg(test)]
    TestEdit {
        Patch tests::COMMENT_PATH;
        action: Action::CommentManage,
        auth: Authentication::Required,
        load: repo = tests::load_repo,
        child: comment(repo) = tests::load_comment,
        body: json(tests::CommentEdit),
        response: tests::CommentView,
        rate: RateLimit::Standard,
        deadline: Duration::from_secs(1),
        body_cap: 128,
        precondition: if_match,
        handle: tests::edit,
        replay: tests::edit_fixture,
    }
    #[cfg(test)]
    TestPages {
        Get tests::PAGE_PATH;
        action: Action::HealthRead,
        auth: Authentication::Public,
        load: instance = tests::counted_instance,
        body: empty,
        response: crate::request_meta::Page<tests::CommentView>,
        rate: RateLimit::Read,
        deadline: Duration::from_secs(1),
        body_cap: 0,
        pagination: cursor,
        handle: tests::page,
        replay: health_fixture,
    }
    #[cfg(test)]
    TestSignIn {
        Post tests::SIGN_IN_PATH;
        action: Action::HealthRead,
        auth: Authentication::Public,
        load: instance = tests::counted_instance,
        body: empty,
        response: Health,
        rate: RateLimit::SignIn,
        deadline: Duration::from_secs(1),
        body_cap: 0,
        csrf_exempt: "Admission fixture with no browser credentials",
        handle: tests::counted_password_handler,
        replay: health_fixture,
    }
    #[cfg(test)]
    TestSetup {
        Post tests::SETUP_PATH;
        action: Action::HealthRead,
        auth: Authentication::Public,
        load: instance = tests::counted_instance,
        body: empty,
        response: Health,
        rate: RateLimit::Setup,
        deadline: Duration::from_secs(1),
        body_cap: 0,
        csrf_exempt: "Admission fixture with no browser credentials",
        handle: tests::counted_password_handler,
        replay: health_fixture,
    }
    #[cfg(test)]
    TestExempt {
        Post "/fixture/non-browser";
        action: Action::CommentManage,
        auth: Authentication::Required,
        load: repo = tests::load_repo,
        child: comment(repo) = tests::load_comment,
        body: json(tests::CommentEdit),
        response: tests::CommentView,
        rate: RateLimit::Standard,
        deadline: Duration::from_secs(1),
        body_cap: 32,
        csrf_exempt: "Fixture for a separately authenticated, cookie-free protocol",
        handle: tests::edit,
        replay: tests::exempt_fixture,
    }
    #[cfg(test)]
    TestDb {
        Post tests::DB_PATH;
        action: Action::InstanceSettingsWrite,
        auth: Authentication::Required,
        load: instance = tests::load_claimed_instance,
        body: empty,
        response: tests::InstanceEdit,
        rate: RateLimit::Standard,
        deadline: Duration::from_secs(1),
        body_cap: 0,
        precondition: if_match,
        handle: tests::invalidate_instance,
        replay: tests::db_fixture,
    }
}
