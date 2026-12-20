use super::*;
use crate::{
    FormObject,
    request_meta::{AuthorizedRequest, Page, PageRequest, Version},
};
use braid_authz::{Repository, RepositoryRole, RepositoryTarget, Target};
use braid_db::conformance::fixture_flag;
use braid_db::{
    DbError, FlagKey, IssuedCredential, LoginKey, Mutation, NewUser, NewWebSession, PageLimit,
    PageRequest as DbPageRequest, PasswordHash, Request as DbRequest, SetupTokenHash,
    WebSessionClient, WebSessionHash,
};
use braid_db_mem::MemDb;
use braid_outbox::{
    Wake,
    live::{Cursor, Live},
};
use braid_rt::Runtime;
use braid_types::{
    AgentId, BraidComponent, DeployKeyId, JobId, PushRule, RepoId, RequestId, SessionGrants,
    SessionId, TokenId, TokenScope, TokenScopes, TrustTier, WebSessionId,
};
use rt_sim::{SimRuntime, Simulation, Step};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use std::{future::poll_fn, task::Poll};

const USER: &str = "0194504a-0000-7000-8000-000000000001";
const REPO: &str = "0194504a-0000-7000-8000-000000000002";
pub(crate) const BROWSER_SESSION: &str = "0194504a-0000-7000-8000-000000000003";

pub(super) fn principal() -> Principal {
    Principal {
        user: USER.parse().unwrap(),
        instance_admin: false,
    }
}

fn actors() -> Vec<Actor> {
    let user = principal().user;
    let repo = REPO.parse::<RepoId>().unwrap();
    let session = REPO.parse::<SessionId>().unwrap();
    let agent = USER.parse::<AgentId>().unwrap();
    let token = REPO.parse::<TokenId>().unwrap();
    let scopes = [
        TokenScope::RepoRead,
        TokenScope::RepoWrite,
        TokenScope::Queue,
        TokenScope::SessionsStart,
        TokenScope::SessionsAttach,
        TokenScope::InboxRead,
        TokenScope::ChecksWrite,
        TokenScope::Admin,
    ];
    let mut actors = vec![
        Actor::Anonymous,
        Actor::User { user },
        Actor::Session {
            session,
            agent,
            principal: user,
            grants: SessionGrants {
                repo,
                branch_scope: None,
                push: PushRule::Never,
            },
        },
        Actor::Reviewer {
            session,
            agent,
            repo,
        },
        Actor::Job {
            job: USER.parse::<JobId>().unwrap(),
            trust_tier: TrustTier::Protected,
            repo,
            permissions: ["repo:read".to_owned()].into(),
        },
        Actor::DeployKey {
            key: USER.parse::<DeployKeyId>().unwrap(),
            repo,
            write: true,
        },
        Actor::Braid {
            component: BraidComponent::Queue,
        },
        Actor::Token {
            user,
            token,
            scopes: TokenScopes {
                scopes: scopes.into(),
                repositories: Some([repo].into()),
            },
        },
    ];
    actors.extend(
        std::iter::once(None)
            .chain(scopes.into_iter().map(Some))
            .map(|scope| Actor::Token {
                user,
                token,
                scopes: TokenScopes {
                    scopes: scope.into_iter().collect(),
                    repositories: None,
                },
            }),
    );
    actors
}

fn actor_kind(actor: &Actor) -> &'static str {
    match actor {
        Actor::Anonymous => "anonymous",
        Actor::User { .. } => "user",
        Actor::Token { .. } => "token",
        Actor::Session { .. } => "session",
        Actor::Reviewer { .. } => "reviewer",
        Actor::Job { .. } => "job",
        Actor::DeployKey { .. } => "deploy key",
        Actor::Braid { .. } => "braid",
    }
}

fn simulate<F>(task: impl FnOnce(SimRuntime) -> F) -> usize
where
    F: Future<Output = ()> + Send + 'static,
{
    let mut sim = Simulation::new(42);
    let rt = sim.runtime();
    rt.spawn_detached(task(rt.clone()));
    let mut polls = 0;
    for _ in 0..200 {
        match sim.step() {
            Step::Complete => return polls,
            Step::Polled => polls += 1,
            Step::AdvancedTime => {}
            Step::Stalled => panic!("route simulation stalled:\n{}", sim.trace()),
        }
    }
    panic!("route simulation exceeded the step limit:\n{}", sim.trace())
}

fn status<T>(result: Result<T, ErrorCode>) -> u16 {
    match result {
        Ok(_) => 200,
        Err(ErrorCode::Unauthenticated) => 401,
        Err(ErrorCode::Forbidden) => 403,
        Err(ErrorCode::NotFound) => 404,
        Err(other) => panic!("unexpected outcome in authorization replay: {other:?}"),
    }
}

struct TestReady;

impl<D> crate::ReadinessProbe<D> for TestReady {
    fn ready<'a>(&'a self, _: &'a D) -> std::pin::Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(async { true })
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ScriptedPassword;

impl crate::identity::PasswordVerifier for ScriptedPassword {
    async fn verify(&self, _: crate::identity::PasswordVerification) -> std::io::Result<bool> {
        Ok(true)
    }
}

pub(crate) struct DenyPassword;

impl PasswordStarter for DenyPassword {
    fn start(
        &self,
        _: crate::identity::PasswordRequest,
        _: crate::identity::PasswordSignInBody,
    ) -> Pin<
        Box<
            dyn Future<
                    Output = Result<
                        crate::identity::PasswordOutcome,
                        crate::identity::PasswordSignInError,
                    >,
                > + Send
                + '_,
        >,
    > {
        Box::pin(async {
            Ok(crate::identity::PasswordOutcome::InvalidCredentials { remaining: 4 })
        })
    }

    fn drain(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async {})
    }
}

pub(crate) async fn enroll_fixture(
    db: &impl Db,
    totp: &crate::identity::totp::TotpService,
    rt: &impl Runtime,
) -> (totp_rs::Totp, crate::identity::totp::RecoveryCodes) {
    use crate::identity::totp::EnrollmentSession;
    let login = db
        .lookup_login(&LoginKey::new("admin").unwrap())
        .await
        .unwrap()
        .unwrap();
    let session = EnrollmentSession {
        account: &login.user,
        id: BROWSER_SESSION.parse().unwrap(),
    };
    let (draft, provisioning) = totp.begin_enrollment(session, "Test", rt).unwrap().unwrap();
    let app = totp_rs::Builder::new()
        .with_secret(totp_rs::Secret::try_from_base32(provisioning.manual_key()).unwrap())
        .build()
        .unwrap();
    let code = app
        .generate(u64::try_from(rt.now().as_unix_micros() / 1_000_000).unwrap())
        .to_string();
    let codes = totp
        .confirm_enrollment(db, db_request(), session, draft, &code, rt)
        .await
        .unwrap()
        .unwrap();
    (app, codes)
}

async fn replay_factor(
    rt: &SimRuntime,
    db: &std::sync::Arc<MemDb>,
    totp: &crate::identity::totp::TotpService,
) -> (braid_db::PendingPasswordPresentation, Vec<u8>) {
    use crate::identity::{
        PasswordOutcome, PasswordRequest, PasswordSignIn, PasswordSignInBody, Protocol,
    };
    use std::sync::Arc;
    let (_, codes) = enroll_fixture(db.as_ref(), totp, rt).await;
    let PasswordOutcome::Pending { continuation, .. } = PasswordSignIn::default()
        .start(
            Arc::clone(db),
            rt,
            Arc::new(ScriptedPassword),
            PasswordRequest {
                request: db_request(),
                protocol: Protocol::WebPassword,
                source: "127.0.0.1".parse().unwrap(),
            },
            PasswordSignInBody::parse_json(br#"{"login":"admin","password":"fixture"}"#).unwrap(),
        )
        .await
        .unwrap()
    else {
        panic!("expected an enrolled account's continuation")
    };
    let pending = crate::credentials::present_pending_password(
        continuation.selector(),
        continuation.bearer(),
        "127.0.0.1".parse().unwrap(),
    )
    .unwrap();
    let body =
        serde_json::to_vec(&json!({"method":"recovery_code","code":codes.iter().next().unwrap()}))
            .unwrap();
    (pending, body)
}

pub(crate) struct FixtureSetupHasher;

impl crate::setup::SetupPasswordHasher for FixtureSetupHasher {
    async fn hash(
        &self,
        _job: crate::setup::SetupPasswordHashJob,
    ) -> std::io::Result<PasswordHash> {
        Ok(PasswordHash::from_phc("fixture".into()))
    }
}

fn replay(routes: &'static [Route]) {
    assert!(!routes.is_empty());
    for (index, route) in routes.iter().enumerate() {
        let spec = route.spec();
        assert_eq!(
            spec.path.starts_with("/api/v1/setup/"),
            spec.authentication == Authentication::SetupToken
        );
        assert!(
            routes[..index].iter().all(|other| {
                other.spec().path != spec.path || other.spec().method != spec.method
            })
        );
        for actor in actors() {
            simulate(|rt| async move {
                let fixture = (route.replay)(&actor);
                let db = std::sync::Arc::new(fixture.database.open(rt.clone()).await);
                let expected = match decide(&actor, spec.action, &fixture.resource) {
                    Decision::Allow => 200,
                    Decision::Deny => match fixture.visibility {
                        Some((action, resource))
                            if decide(&actor, action, &resource) == Decision::Deny =>
                        {
                            404
                        }
                        _ => 403,
                    },
                };
                let expected = match spec.authentication {
                    Authentication::Required if actor == Actor::Anonymous => 401,
                    Authentication::WebSession
                        if !matches!(actor, Actor::User { .. })
                            || fixture.request.metadata.web_session.is_none() =>
                    {
                        401
                    }
                    _ => expected,
                };
                let page = PageRequest::new(PageLimit::new(50).unwrap(), None).unwrap();
                let mut request = fixture.request;
                request.metadata.page = spec.cursor_paged.then_some(&page);
                let totp = crate::identity::totp::TotpService::new(&[5; 32]);
                let factor_body;
                let pending = if spec.authentication == Authentication::PasswordContinuation {
                    let (pending, body) = replay_factor(&rt, &db, &totp).await;
                    factor_body = body;
                    request.body = &factor_body;
                    Some(pending)
                } else {
                    None
                };
                let password = Some(PasswordCall {
                    starter: &DenyPassword,
                    rt: &rt,
                    totp: &totp,
                    pending: pending.as_ref(),
                    cookies: crate::http::SessionCookies::default(),
                    allow_second_factor: true,
                });
                let account;
                let enrollment_body;
                let enrollment = if spec.secure_browser_write {
                    account = db
                        .lookup_login(&LoginKey::new("admin").unwrap())
                        .await
                        .unwrap()
                        .unwrap()
                        .user;
                    let session = crate::identity::totp::EnrollmentSession {
                        account: &account,
                        id: request.metadata.web_session.unwrap(),
                    };
                    let issuer = "Braid";
                    if spec.request_type.is_some() {
                        let (draft, provisioning) = totp
                            .begin_enrollment(session, issuer, &rt)
                            .unwrap()
                            .unwrap();
                        let app = totp_rs::Builder::new()
                            .with_secret(
                                totp_rs::Secret::try_from_base32(provisioning.manual_key())
                                    .unwrap(),
                            )
                            .build()
                            .unwrap();
                        let seconds = u64::try_from(braid_rt::Clock::now(&rt).as_unix_micros())
                            .unwrap()
                            / 1_000_000;
                        enrollment_body = serde_json::to_vec(&json!({
                            "draft_id": hex::encode(draft.as_bytes()),
                            "code": app.generate(seconds).to_string(),
                        }))
                        .unwrap();
                        request.body = &enrollment_body;
                    }
                    Some(EnrollmentCall {
                        service: &totp,
                        session,
                        issuer,
                        rt: &rt,
                    })
                } else {
                    None
                };
                let live = Live::new(Wake::default());
                let _stream = if let Some(id) = request.context.param("stream_id") {
                    let id: RequestId = id.parse().unwrap();
                    Some(
                        live.open(db.as_ref(), id.into(), principal().user, Cursor::Fresh)
                            .await
                            .unwrap(),
                    )
                } else {
                    None
                };
                let setup = crate::setup::routes::SetupService::new(
                    rt.clone(),
                    FixtureSetupHasher,
                    crate::http::SessionCookies::default(),
                );
                let mut services = Services::new(db.as_ref()).with_readiness(Some(&TestReady));
                services.setup = Some(&setup);
                let actual = route
                    .dispatch_reply(
                        &services.for_request(password, enrollment),
                        request,
                        Some(crate::events::Call {
                            live: &live,
                            cursor: Cursor::Fresh,
                        }),
                    )
                    .await;
                assert_eq!(
                    status(actual),
                    expected,
                    "{} {:?} as {} ({actor:?})",
                    spec.path,
                    spec.method,
                    actor_kind(&actor),
                );
            });
        }
    }
}

pub(crate) const VALID_SETUP_TOKEN: &str =
    "brd_setup_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

pub(super) fn validate_setup_fixture(actor: &Actor) -> Replay<'_> {
    setup_fixture(actor, br#"{"token":"brd_setup_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}"#)
}

pub(super) fn claim_setup_fixture(actor: &Actor) -> Replay<'_> {
    setup_fixture(actor, br#"{"token":"brd_setup_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","username":"admin","password":"fixture password"}"#)
}

fn setup_fixture<'a>(actor: &'a Actor, body: &'static [u8]) -> Replay<'a> {
    Replay {
        request: request(actor, &[], body, CsrfProof::MissingOrInvalid),
        resource: Resource::new(Target::Setup(braid_authz::Setup::FreshWithToken)),
        visibility: None,
        database: DatabaseFixture::SetupOpen,
    }
}

#[test]
fn wa_3_registered_routes_match_decide() {
    replay(ROUTES);
}

#[test]
fn health_dispatches_without_a_body_or_csrf() {
    simulate(|rt| async move {
        let route = route(Method::Get, "/healthz");
        let db = MemDb::new(rt);
        let services = Services::new(&db);
        let request = request(&Actor::Anonymous, &[], b"", CsrfProof::MissingOrInvalid);
        assert_eq!(
            route.dispatch(&services, request).await.unwrap().json(),
            br#"{"ok":true}"#
        );
        let request = Request {
            body: b" ",
            ..request
        };
        assert_eq!(
            route.dispatch(&services, request).await.err(),
            Some(ErrorCode::PayloadTooLarge)
        );
        assert!(route.spec().request_type.is_none());
        assert!(route.spec().request_schema.is_none());
    });
}

#[test]
fn readiness_requires_a_probe_but_liveness_does_not() {
    simulate(|rt| async move {
        let db = MemDb::new(rt);
        let services = Services::new(&db);
        let request = request(&Actor::Anonymous, &[], b"", CsrfProof::MissingOrInvalid);
        let readiness = route(Method::Get, "/readyz");
        assert_eq!(
            readiness.dispatch(&services, request).await.err(),
            Some(ErrorCode::Unavailable)
        );
        assert_eq!(
            route(Method::Get, "/healthz")
                .dispatch(&services, request)
                .await
                .unwrap()
                .json(),
            br#"{"ok":true}"#
        );
    });
}

fn route(method: Method, path: &str) -> &'static Route {
    ROUTES
        .iter()
        .find(|route| route.spec().method == method && route.spec().path == path)
        .expect("registered route")
}

pub(super) fn open_events_fixture(actor: &Actor) -> Replay<'_> {
    events_fixture(request(actor, &[], b"", CsrfProof::MissingOrInvalid))
}

pub(super) fn replace_topics_fixture(actor: &Actor) -> Replay<'_> {
    events_fixture(request(
        actor,
        &[("stream_id", REPO)],
        br#"{"topics":["account"]}"#,
        CsrfProof::Verified,
    ))
}

fn events_fixture(mut request: Request<'_>) -> Replay<'_> {
    request.metadata.web_session = Some(BROWSER_SESSION.parse().unwrap());
    Replay {
        resource: Resource {
            principal: request.context.principal,
            ..Resource::new(Target::Account(principal().user))
        },
        request,
        visibility: None,
        database: DatabaseFixture::Empty,
    }
}

pub(super) fn request<'a>(
    actor: &'a Actor,
    params: &'a [(&'a str, &'a str)],
    body: &'a [u8],
    csrf: CsrfProof,
) -> Request<'a> {
    Request {
        context: LoadContext {
            actor,
            principal: actor.principal_user().map(|_| principal()),
            params,
        },
        body,
        csrf,
        metadata: RequestMetadata {
            id: db_request().id,
            peer_ip: "127.0.0.1".parse().unwrap(),
            device_description: None,
            web_session: None,
            idempotency_key: None,
            if_match: None,
            page: None,
        },
    }
}

fn edit_request<'a>(
    actor: &'a Actor,
    params: &'a [(&'a str, &'a str)],
    body: &'a [u8],
    csrf: CsrfProof,
) -> Request<'a> {
    let mut request = request(actor, params, body, csrf);
    request.metadata.if_match = Some(Version::new(7));
    request
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct CommentEdit {
    text: String,
    #[serde(default, deserialize_with = "optional_comment_state")]
    state: Option<CommentState>,
}

fn optional_comment_state<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<CommentState>, D::Error> {
    Ok(Option::<FormObject<CommentState>>::deserialize(deserializer)?.map(|state| state.0))
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
enum CommentState {
    NeedsReview {
        #[serde(default)]
        reviewers: Vec<String>,
    },
    Resolved {
        rationale: String,
    },
}

pub(super) struct Repo {
    id: RepoId,
}

pub(super) struct Comment {
    number: u32,
}

#[derive(Serialize, JsonSchema)]
pub(super) struct CommentView {
    comment: u32,
    text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    state: Option<CommentState>,
}

pub(super) const COMMENT_PATH: &str = "/api/v1/repos/{repo}/comments/{comment}";
pub(super) const PAGE_PATH: &str = "/api/v1/fixture/pages";
pub(crate) const SIGN_IN_PATH: &str = "/api/v1/fixture/sign-in";
pub(crate) const SETUP_PATH: &str = "/api/v1/fixture/setup";

thread_local! {
    pub(crate) static RESOURCE_LOADS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static PASSWORD_WORK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) async fn counted_instance(
    services: &Services<'_, impl Db>,
    ctx: &LoadContext<'_>,
    body: &NoBody,
) -> Result<Option<Loaded<'static, ()>>, ErrorCode> {
    RESOURCE_LOADS.with(|n| n.set(n.get() + 1));
    load_instance(services, ctx, body).await
}

pub(super) async fn counted_password_handler(
    services: &Services<'_, impl Db>,
    request: &AuthorizedRequest<'_>,
    instance: (),
    body: NoBody,
) -> Result<Health, ErrorCode> {
    // Stand in for submission to the expensive password worker.
    PASSWORD_WORK.with(|n| n.set(n.get() + 1));
    health(services, request, instance, body).await
}
const PARAMS: &[(&str, &str)] = &[("repo", "one"), ("comment", "7")];
const BODY: &[u8] = br#"{"text":"edited"}"#;

fn repository_facts() -> Repository {
    Repository {
        id: REPO.parse().unwrap(),
        membership: Some((principal().user, RepositoryRole::Member)),
        signed_in_read: false,
        public: false,
        anonymous_access: false,
        reader_comments: false,
        archived: false,
    }
}

pub(super) fn edit_fixture(actor: &Actor) -> Replay<'_> {
    let request = edit_request(actor, PARAMS, BODY, CsrfProof::Verified);
    let resource = Resource {
        principal: actor.principal_user().map(|_| principal()),
        ..Resource::new(Target::Repository(
            repository_facts(),
            RepositoryTarget::Owned(principal().user),
        ))
    };
    Replay {
        request,
        resource,
        visibility: Some((
            Action::RepositoryRead,
            Resource {
                target: Target::Repository(repository_facts(), RepositoryTarget::Repository),
                ..resource
            },
        )),
        database: DatabaseFixture::Empty,
    }
}

pub(super) fn exempt_fixture(actor: &Actor) -> Replay<'_> {
    let mut fixture = edit_fixture(actor);
    fixture.request.metadata.if_match = None;
    fixture
}

pub(super) async fn load_repo(
    _services: &Services<'_, impl Db>,
    ctx: &LoadContext<'_>,
    _body: &CommentEdit,
) -> Result<Option<Loaded<'static, Repo>>, ErrorCode> {
    let mut facts = repository_facts();
    match ctx.param("repo") {
        Some("one") => {}
        Some("two") => facts.id = USER.parse().unwrap(),
        _ => return Ok(None),
    }
    let resource = Resource {
        principal: ctx.principal,
        ..Resource::new(Target::Repository(facts, RepositoryTarget::Repository))
    };
    Ok(Some(Loaded {
        value: Repo { id: facts.id },
        resource,
        visibility: None,
    }))
}

pub(super) async fn load_comment<'a>(
    _services: &Services<'_, impl Db>,
    ctx: &LoadContext<'_>,
    repo: &Loaded<'a, Repo>,
    _body: &CommentEdit,
) -> Result<Option<Loaded<'a, Comment>>, ErrorCode> {
    if repo.value.id != REPO.parse().unwrap() || ctx.param("comment") != Some("7") {
        return Ok(None);
    }
    Ok(Some(Loaded {
        value: Comment { number: 7 },
        resource: Resource {
            target: Target::Repository(
                repository_facts(),
                RepositoryTarget::Owned(principal().user),
            ),
            ..repo.resource
        },
        visibility: Some((Action::RepositoryRead, repo.resource)),
    }))
}

pub(super) async fn edit(
    _services: &Services<'_, impl Db>,
    request: &AuthorizedRequest<'_>,
    repo: Repo,
    comment: Comment,
    body: CommentEdit,
) -> Result<CommentView, ErrorCode> {
    assert_eq!(request.actor.principal_user(), Some(principal().user));
    assert_eq!(repo.id, REPO.parse().unwrap());
    if request
        .metadata
        .if_match
        .is_some_and(|version| version.get() != u64::from(comment.number))
    {
        return Err(ErrorCode::Conflict);
    }
    Ok(CommentView {
        comment: comment.number,
        text: body.text,
        state: body.state,
    })
}

pub(super) async fn page(
    _services: &Services<'_, impl Db>,
    request: &AuthorizedRequest<'_>,
    _instance: (),
    _body: NoBody,
) -> Result<Page<CommentView>, ErrorCode> {
    let page = request.metadata.page.ok_or(ErrorCode::InvalidRequest)?;
    let after = match page.cursor() {
        None => 0,
        Some(cursor) => cursor
            .parse::<u32>()
            .ok()
            .filter(|value| (1..=3).contains(value))
            .ok_or(ErrorCode::InvalidRequest)?,
    };
    let through = (after + u32::from(page.limit().get())).min(3);
    page.finish(
        ((after + 1)..=through)
            .map(|comment| CommentView {
                comment,
                text: "edited".into(),
                state: None,
            })
            .collect(),
        (through < 3).then(|| through.to_string()),
    )
}

fn resolve<'a>(document: &'a Value, schema: &'a Value) -> &'a Value {
    match schema.get("$ref") {
        Some(reference) => document
            .pointer(reference.as_str().unwrap().strip_prefix('#').unwrap())
            .expect("local reference resolves"),
        None => schema,
    }
}

#[test]
fn openapi_uses_route_types_in_the_correct_serde_direction() {
    let doc = crate::openapi::document(ROUTES);
    let op = &doc["paths"][COMMENT_PATH]["patch"];
    let schemas = &doc["components"]["schemas"];
    assert_eq!(op["security"], json!([{"bearer": []}, {"session": []}]));
    assert_eq!(op["x-braid-action"], "CommentManage");
    assert_eq!(op["x-braid-csrf-required"], true);
    assert_eq!(op["x-braid-body-cap"], 128);
    assert_eq!(op["x-braid-deadline-ms"], 1000);
    assert_eq!(op["requestBody"]["required"], true);
    let input = resolve(
        &doc,
        &op["requestBody"]["content"]["application/json"]["schema"],
    );
    assert_eq!(input["additionalProperties"], false);
    assert_eq!(input["required"], json!(["text"]));
    assert_eq!(input["properties"]["text"]["type"], "string");
    assert_eq!(
        input["properties"]["state"]["anyOf"][0]["$ref"],
        "#/components/schemas/Input.CommentState"
    );
    let output = resolve(
        &doc,
        &op["responses"]["200"]["content"]["application/json"]["schema"],
    );
    assert_eq!(output["required"], json!(["comment", "text"]));
    assert_eq!(output["properties"]["comment"]["type"], "integer");
    assert_eq!(
        output["properties"]["state"]["anyOf"][0]["$ref"],
        "#/components/schemas/CommentState"
    );
    let request_state = &schemas["Input.CommentState"]["oneOf"][0];
    let response_state = &schemas["CommentState"]["oneOf"][0];
    assert_eq!(
        request_state["properties"]["status"]["const"],
        "needs_review"
    );
    assert_eq!(request_state["required"], json!(["status"]));
    assert!(
        response_state["required"]
            .as_array()
            .unwrap()
            .contains(&json!("reviewers")),
        "a defaulted input field is still emitted on output"
    );
    assert_eq!(
        response_state["properties"]["reviewers"]["items"]["type"],
        "string"
    );
}

#[test]
fn openapi_publishes_bounded_paging_and_write_preconditions_on_opted_in_routes() {
    let doc = crate::openapi::document(ROUTES);
    let page = &doc["paths"][PAGE_PATH]["get"];
    assert_eq!(page["parameters"][0]["name"], "cursor");
    assert_eq!(page["parameters"][0]["in"], "query");
    assert_eq!(page["parameters"][0]["x-braid-max-bytes"], 512);
    assert_eq!(page["parameters"][1]["name"], "limit");
    assert_eq!(
        page["parameters"][1]["schema"],
        json!({"type": "integer", "minimum": 1, "maximum": 100, "default": 50})
    );
    let response = resolve(
        &doc,
        &page["responses"]["200"]["content"]["application/json"]["schema"],
    );
    let items = &response["properties"]["items"];
    assert_eq!(items["type"], "array");
    assert_eq!(
        resolve(&doc, &items["items"])["properties"]["text"]["type"],
        "string"
    );
    assert_eq!(
        response["properties"]["next_cursor"]["type"],
        json!(["string", "null"])
    );

    let edit = &doc["paths"][COMMENT_PATH]["patch"]["parameters"];
    assert_eq!(edit.as_array().unwrap().len(), 4);
    for (i, name) in ["repo", "comment"].into_iter().enumerate() {
        assert_eq!(edit[i]["name"], name);
        assert_eq!(edit[i]["in"], "path");
        assert_eq!(edit[i]["required"], true);
    }
    assert_eq!(edit[2]["name"], "Idempotency-Key");
    assert_eq!(edit[2]["schema"]["maxLength"], 128);
    assert_eq!(edit[3]["name"], "If-Match");
    assert_eq!(edit[3]["required"], true);

    let health = &doc["paths"]["/healthz"]["get"];
    assert_eq!(health["security"], json!([]));
    assert_eq!(health["parameters"], json!([]));
    assert!(health.get("requestBody").is_none());
}

#[test]
fn openapi_documents_the_shared_error_envelope_and_correlation_id() {
    let doc = crate::openapi::document(ROUTES);
    let responses = &doc["paths"]["/healthz"]["get"]["responses"];
    let error = resolve(&doc, &responses["default"]);
    let schema = resolve(&doc, &error["content"]["application/json"]["schema"]);
    assert_eq!(schema["required"], json!(["code", "message", "request_id"]));
    assert_eq!(schema["properties"]["message"]["type"], "string");
    let codes = resolve(&doc, &schema["properties"]["code"]);
    let codes: Vec<_> = codes["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|variant| variant["const"].as_str().unwrap())
        .collect();
    assert_eq!(
        codes,
        [
            "invalid_request",
            "unauthenticated",
            "forbidden",
            "not_found",
            "conflict",
            "payload_too_large",
            "headers_too_large",
            "rate_limited",
            "deadline_exceeded",
            "unavailable",
            "internal",
        ]
    );

    let header = resolve(&doc, &error["headers"]["X-Request-Id"]);
    assert_eq!(header["required"], true);
    assert_eq!(error["headers"], responses["200"]["headers"]);
    let id = resolve(&doc, &header["schema"]);
    assert_eq!(*id, *resolve(&doc, &schema["properties"]["request_id"]));
    let limited = resolve(&doc, &responses["429"]);
    assert_eq!(limited["content"], error["content"]);
    assert_eq!(
        limited["headers"]["X-Request-Id"],
        error["headers"]["X-Request-Id"]
    );
    assert_eq!(
        limited["headers"]["Retry-After"]["schema"],
        json!({"type": "integer", "minimum": 1})
    );
    assert_eq!(resolve(&doc, id)["format"], "uuid");
}

#[test]
fn openapi_publishes_sse_and_cookie_only_topics() {
    let doc = crate::openapi::document(ROUTES);
    let get = &doc["paths"]["/api/v1/events"]["get"];
    assert_eq!(get["security"], json!([{"session": []}]));
    assert_eq!(get["parameters"][0]["name"], "Last-Event-ID");
    let media = &get["responses"]["200"]["content"];
    assert!(media.get("application/json").is_none());
    let data = resolve(&doc, &media["text/event-stream"]["schema"]);
    assert_eq!(data["anyOf"].as_array().unwrap().len(), 3);
    let post = &doc["paths"]["/api/v1/events/{stream_id}/topics"]["post"];
    assert_eq!(post["security"], get["security"]);
    assert_eq!(post["x-braid-csrf-required"], true);
    let body = resolve(
        &doc,
        &post["requestBody"]["content"]["application/json"]["schema"],
    );
    assert_eq!(body["properties"]["topics"]["maxItems"], 1);
}

#[test]
fn wa_3_nested_routes_check_token_scope_and_visibility() {
    simulate(|rt| async move {
        let route = route(Method::Patch, COMMENT_PATH);
        let db = MemDb::new(rt);
        let services = Services::new(&db);
        let user = Actor::User {
            user: principal().user,
        };
        let loaded = edit_request(&user, PARAMS, BODY, CsrfProof::Verified);
        assert_eq!(
            route.dispatch(&services, loaded).await.unwrap().json(),
            br#"{"comment":7,"text":"edited"}"#,
        );
        let with_defaulted_state = edit_request(
            &user,
            PARAMS,
            br#"{"text":"edited","state":{"status":"needs_review"}}"#,
            CsrfProof::Verified,
        );
        assert_eq!(
            route
                .dispatch(&services, with_defaulted_state)
                .await
                .unwrap()
                .json(),
            br#"{"comment":7,"text":"edited","state":{"status":"needs_review","reviewers":[]}}"#,
        );
        for params in [
            [("repo", "two"), ("comment", "7")],
            [("repo", "one"), ("comment", "8")],
            [("repo", "absent"), ("comment", "7")],
        ] {
            let wrong_parent_or_child = edit_request(&user, &params, BODY, CsrfProof::Verified);
            assert_eq!(
                route.dispatch(&services, wrong_parent_or_child).await.err(),
                Some(ErrorCode::NotFound),
            );
        }
        let invisible = edit_request(&Actor::Anonymous, PARAMS, BODY, CsrfProof::Verified);
        assert_eq!(
            route.dispatch(&services, invisible).await.err(),
            Some(ErrorCode::Unauthenticated),
        );
    });
}

#[test]
fn mutations_fail_closed_without_csrf_and_exemptions_are_visible() {
    simulate(|rt| async move {
        let edit = route(Method::Patch, COMMENT_PATH);
        let exempt = route(Method::Post, "/fixture/non-browser");
        let db = MemDb::new(rt);
        let services = Services::new(&db);
        let user = Actor::User {
            user: principal().user,
        };
        let unverified = request(&user, PARAMS, BODY, CsrfProof::MissingOrInvalid);
        assert_eq!(edit.spec().csrf, CsrfPolicy::Required);
        assert_eq!(
            edit.dispatch(&services, unverified).await.err(),
            Some(ErrorCode::Forbidden)
        );
        assert!(matches!(exempt.spec().csrf, CsrfPolicy::Exempt(reason) if !reason.is_empty()));
        assert!(exempt.dispatch(&services, unverified).await.is_ok());
        let anonymous = request(&Actor::Anonymous, PARAMS, BODY, CsrfProof::MissingOrInvalid);
        assert_eq!(
            exempt.dispatch(&services, anonymous).await.err(),
            Some(ErrorCode::Unauthenticated)
        );
    });
}

#[test]
fn typed_body_rejects_wrong_shapes_and_oversize_payloads() {
    simulate(|rt| async move {
        let route = route(Method::Patch, COMMENT_PATH);
        let db = MemDb::new(rt);
        let services = Services::new(&db);
        let user = Actor::User {
            user: principal().user,
        };
        for invalid in [b"".as_slice(), br#"{"text":["edited"]}"#, br#"{"text":1}"#] {
            let request = edit_request(&user, PARAMS, invalid, CsrfProof::Verified);
            assert_eq!(
                route.dispatch(&services, request).await.err(),
                Some(ErrorCode::InvalidRequest)
            );
        }
        let too_large = [b' '; 129];
        let request = request(&user, PARAMS, &too_large, CsrfProof::Verified);
        assert_eq!(
            route.dispatch(&services, request).await.err(),
            Some(ErrorCode::PayloadTooLarge)
        );
    });
}

pub(crate) enum DatabaseFixture {
    Empty,
    Claimed,
    SetupOpen,
}

impl DatabaseFixture {
    pub(crate) async fn open(self, rt: SimRuntime) -> MemDb {
        let db = MemDb::new(rt.clone());
        if let Self::SetupOpen = self {
            let digest = crate::credentials::CredentialKind::SetupToken
                .digest(VALID_SETUP_TOKEN)
                .unwrap();
            db.rotate_setup_token(
                db_request(),
                IssuedCredential {
                    hash: SetupTokenHash::from_bytes(*digest.as_bytes()),
                    display_hint: [1; 4],
                },
            )
            .await
            .unwrap();
        }
        if let Self::Claimed = self {
            let token = || SetupTokenHash::from_bytes([1; 32]);
            db.rotate_setup_token(
                db_request(),
                IssuedCredential {
                    hash: token(),
                    display_hint: [1; 4],
                },
            )
            .await
            .unwrap();
            db.create_first_admin(
                db_request(),
                token(),
                NewUser {
                    id: principal().user,
                    username: LoginKey::new("admin").unwrap(),
                    email: None,
                    password: PasswordHash::from_phc("fixture".into()),
                },
                NewWebSession {
                    id: BROWSER_SESSION.parse().unwrap(),
                    hash: WebSessionHash::from_bytes([3; 32]),
                    display_hint: [3; 4],
                    client: WebSessionClient::new("Test browser", "192.0.2.10".parse().unwrap()),
                },
            )
            .await
            .unwrap();
        }
        db
    }
}

fn db_request() -> DbRequest {
    DbRequest {
        id: USER.parse::<RequestId>().unwrap(),
    }
}

pub(crate) const DB_PATH: &str = "/api/v1/fixture/instance-invalidation";

pub(super) fn db_fixture(actor: &Actor) -> Replay<'_> {
    let mut request = request(actor, &[], b"", CsrfProof::Verified);
    request.metadata.if_match = Some(Version::new(0));
    let admin = actor.principal_user().map(|user| Principal {
        user,
        instance_admin: true,
    });
    request.context.principal = admin;
    Replay {
        request,
        resource: Resource {
            principal: admin,
            ..Resource::new(Target::Instance)
        },
        visibility: None,
        database: DatabaseFixture::Claimed,
    }
}

pub(super) struct ClaimedInstance;

#[derive(Serialize, JsonSchema)]
pub(super) struct InstanceEdit {
    seq: i64,
    session: Option<WebSessionId>,
    device: String,
    address: std::net::IpAddr,
}

// MemDb itself completes immediately. Yield at both I/O boundaries so the
// replay exercises a loader and a handler that return Pending on first poll.
async fn io_boundary() {
    let mut pending = true;
    poll_fn(|cx| {
        if std::mem::take(&mut pending) {
            cx.waker().wake_by_ref();
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    })
    .await;
}

pub(super) async fn load_claimed_instance(
    services: &Services<'_, impl Db>,
    ctx: &LoadContext<'_>,
    _body: &NoBody,
) -> Result<Option<Loaded<'static, ClaimedInstance>>, ErrorCode> {
    io_boundary().await;
    let claimed = services
        .db
        .is_claimed()
        .await
        .map_err(|_| ErrorCode::Internal)?;
    Ok(claimed.then_some(Loaded {
        value: ClaimedInstance,
        resource: Resource {
            principal: ctx.principal,
            ..Resource::new(Target::Instance)
        },
        visibility: None,
    }))
}

pub(crate) fn instance_edit_key() -> FlagKey {
    fixture_flag("fixture")
}

pub(super) async fn invalidate_instance(
    services: &Services<'_, impl Db>,
    request: &AuthorizedRequest<'_>,
    _instance: ClaimedInstance,
    _body: NoBody,
) -> Result<InstanceEdit, ErrorCode> {
    io_boundary().await;
    assert_eq!(request.metadata.peer_ip.to_string(), "127.0.0.1");
    let expected = request
        .metadata
        .if_match
        .ok_or(ErrorCode::InvalidRequest)?
        .get();
    let commit = services
        .db
        .set_feature_flag(
            Mutation {
                actor: request.actor.clone(),
                request: DbRequest {
                    id: request.metadata.id,
                },
            },
            instance_edit_key(),
            (expected != 0).then_some(expected),
            true,
        )
        .await
        .map_err(|err| match err {
            DbError::Conflict => ErrorCode::Conflict,
            _ => ErrorCode::Internal,
        })?;
    let client = request.metadata.web_session_client();
    Ok(InstanceEdit {
        seq: commit.seq.get(),
        session: request.metadata.web_session,
        device: client.device_description().into(),
        address: client.ip_address(),
    })
}

#[test]
fn wa_3_suspending_db_load_and_handler_share_the_injected_store() {
    let polls = simulate(|rt| async move {
        let route = route(Method::Post, DB_PATH);
        let actor = Actor::User {
            user: principal().user,
        };
        let fixture = db_fixture(&actor);
        let empty = DatabaseFixture::Empty.open(rt.clone()).await;
        assert_eq!(
            route
                .dispatch(&Services::new(&empty), fixture.request)
                .await
                .err(),
            Some(ErrorCode::NotFound),
        );

        let db = fixture.database.open(rt).await;
        let services = Services::new(&db);
        let page = || DbPageRequest {
            after: None,
            limit: PageLimit::new(10).unwrap(),
        };
        let before = db.read_outbox(page()).await.unwrap().items;
        let mut denied = db_fixture(&actor);
        denied.request.context.principal = Some(principal());
        assert_eq!(
            route.dispatch(&services, denied.request).await.err(),
            Some(ErrorCode::Forbidden)
        );
        assert_eq!(db.read_outbox(page()).await.unwrap().items, before);

        let response = route.dispatch(&services, fixture.request).await.unwrap();
        let mut after = db.read_outbox(page()).await.unwrap().items;
        let committed = after.pop().expect("handler committed its outbox event");
        assert_eq!(after, before);
        assert_eq!(committed.actor, actor);
        assert_eq!(
            serde_json::from_slice::<Value>(response.json()).unwrap(),
            json!({"seq": committed.seq.get(), "session": null, "device": "", "address": "127.0.0.1"})
        );
    });
    assert!(
        polls >= 5,
        "each load and the authorized handler must suspend"
    );
}
