use super::*;
use braid_authz::{Repository, RepositoryRole, RepositoryTarget, Target};
use braid_types::{
    AgentId, BraidComponent, DeployKeyId, JobId, PushRule, RepoId, SessionGrants, SessionId,
    TokenId, TokenScope, TokenScopes, TrustTier,
};
use serde::{Deserialize, Serialize};
use std::task::{Context, Poll, Waker};

const USER: &str = "0194504a-0000-7000-8000-000000000001";
const REPO: &str = "0194504a-0000-7000-8000-000000000002";

fn principal() -> Principal {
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

fn complete<T>(future: impl Future<Output = T>) -> T {
    let mut future = std::pin::pin!(future);
    let Poll::Ready(result) = future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    else {
        panic!("the synchronous fixture should not suspend");
    };
    result
}

fn status(result: Result<Vec<u8>, ErrorCode>) -> u16 {
    match result {
        Ok(_) => 200,
        Err(ErrorCode::Forbidden) => 403,
        Err(ErrorCode::NotFound) => 404,
        other => panic!("unexpected outcome in authorization replay: {other:?}"),
    }
}

fn replay(routes: &[Route]) {
    assert!(!routes.is_empty());
    for (index, route) in routes.iter().enumerate() {
        let spec = route.spec();
        assert!(
            routes[..index].iter().all(|other| {
                other.spec().path != spec.path || other.spec().method != spec.method
            })
        );
        for actor in actors() {
            let fixture = (route.replay)(&actor);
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
            let actual = complete(route.dispatch(fixture.request));
            assert_eq!(
                status(actual),
                expected,
                "{} {:?} as {} ({actor:?})",
                spec.path,
                spec.method,
                actor_kind(&actor),
            );
        }
    }
}

#[test]
fn wa_3_registered_routes_match_decide() {
    replay(ROUTES);
}

#[test]
fn health_dispatches_without_a_body_or_csrf() {
    let route = ROUTES
        .iter()
        .find(|route| route.spec().path == "/healthz" && route.spec().method == Method::Get)
        .unwrap();
    let request = request(&Actor::Anonymous, &[], b"", CsrfProof::MissingOrInvalid);
    assert_eq!(
        complete(route.dispatch(request)).unwrap(),
        br#"{"ok":true}"#
    );
    let request = Request {
        body: b" ",
        ..request
    };
    assert_eq!(
        complete(route.dispatch(request)),
        Err(ErrorCode::PayloadTooLarge)
    );
    assert!(route.spec().request_type.is_none());
    assert!((route.spec().response_type)().ends_with("::Health"));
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
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommentEdit {
    text: String,
}

struct Repo {
    id: RepoId,
}

struct Comment {
    number: u32,
}

#[derive(Serialize)]
struct CommentView {
    comment: u32,
    text: String,
}

const PATH: &str = "/api/v1/repos/{repo}/comments/{comment}";
const PARAMS: &[(&str, &str)] = &[("repo", "one"), ("comment", "7")];
const BODY: &[u8] = br#"{"text":"edited"}"#;

const TEST_EDIT: Route = route_macro::route! {
    Patch PATH;
    action: Action::CommentManage,
    load: repo = load_repo,
    child: comment(repo) = load_comment,
    body: json(CommentEdit),
    response: CommentView,
    rate: RateLimit::Standard,
    deadline: Duration::from_secs(1),
    body_cap: 32,
    handle: edit,
    replay: edit_fixture,
};

const TEST_EXEMPT: Route = route_macro::route! {
    Post "/fixture/non-browser";
    action: Action::CommentManage,
    load: repo = load_repo,
    child: comment(repo) = load_comment,
    body: json(CommentEdit),
    response: CommentView,
    rate: RateLimit::Standard,
    deadline: Duration::from_secs(1),
    body_cap: 32,
    csrf_exempt: "Fixture for a separately authenticated, cookie-free protocol",
    handle: edit,
    replay: edit_fixture,
};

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

fn edit_fixture(actor: &Actor) -> Replay<'_> {
    let request = request(actor, PARAMS, BODY, CsrfProof::Verified);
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
    }
}

async fn load_repo(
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

async fn load_comment<'a>(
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

async fn edit(
    actor: &Actor,
    repo: Repo,
    comment: Comment,
    body: CommentEdit,
) -> Result<CommentView, ErrorCode> {
    assert_eq!(actor.principal_user(), Some(principal().user));
    assert_eq!(repo.id, REPO.parse().unwrap());
    Ok(CommentView {
        comment: comment.number,
        text: body.text,
    })
}

#[test]
fn wa_3_nested_routes_check_token_scope_and_visibility() {
    replay(&[TEST_EDIT, TEST_EXEMPT]);
    let user = Actor::User {
        user: principal().user,
    };
    let loaded = request(&user, PARAMS, BODY, CsrfProof::Verified);
    assert_eq!(
        complete(TEST_EDIT.dispatch(loaded)).unwrap(),
        br#"{"comment":7,"text":"edited"}"#,
    );
    for params in [
        [("repo", "two"), ("comment", "7")],
        [("repo", "one"), ("comment", "8")],
        [("repo", "absent"), ("comment", "7")],
    ] {
        let wrong_parent_or_child = request(&user, &params, BODY, CsrfProof::Verified);
        assert_eq!(
            complete(TEST_EDIT.dispatch(wrong_parent_or_child)),
            Err(ErrorCode::NotFound),
        );
    }
    let invisible = request(&Actor::Anonymous, PARAMS, BODY, CsrfProof::Verified);
    assert_eq!(
        complete(TEST_EDIT.dispatch(invisible)),
        Err(ErrorCode::NotFound)
    );
}

#[test]
fn mutations_fail_closed_without_csrf_and_exemptions_are_visible() {
    let user = Actor::User {
        user: principal().user,
    };
    let unverified = request(&user, PARAMS, BODY, CsrfProof::MissingOrInvalid);
    assert_eq!(TEST_EDIT.spec().csrf, CsrfPolicy::Required);
    assert_eq!(
        complete(TEST_EDIT.dispatch(unverified)),
        Err(ErrorCode::Forbidden)
    );
    assert!(matches!(TEST_EXEMPT.spec().csrf, CsrfPolicy::Exempt(reason) if !reason.is_empty()));
    assert!(complete(TEST_EXEMPT.dispatch(unverified)).is_ok());
    let anonymous = request(&Actor::Anonymous, PARAMS, BODY, CsrfProof::MissingOrInvalid);
    assert_eq!(
        complete(TEST_EXEMPT.dispatch(anonymous)),
        Err(ErrorCode::NotFound)
    );
}

#[test]
fn typed_body_rejects_wrong_shapes_and_oversize_payloads() {
    let user = Actor::User {
        user: principal().user,
    };
    for invalid in [b"".as_slice(), br#"{"text":["edited"]}"#, br#"{"text":1}"#] {
        let request = request(&user, PARAMS, invalid, CsrfProof::Verified);
        assert_eq!(
            complete(TEST_EDIT.dispatch(request)),
            Err(ErrorCode::InvalidRequest)
        );
    }
    let too_large = [b' '; 33];
    let request = request(&user, PARAMS, &too_large, CsrfProof::Verified);
    assert_eq!(
        complete(TEST_EDIT.dispatch(request)),
        Err(ErrorCode::PayloadTooLarge)
    );
}
