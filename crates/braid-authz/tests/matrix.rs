//! Compare all closed action cells with an independent additive role model.

use braid_authz::{Action::*, RepositoryRole::*, *};
use braid_types::{
    Actor, AgentId, BraidComponent, DeployKeyId, JobId, PushRule, RepoId, SessionGrants, SessionId,
    Timestamp, TokenId, TokenScope, TokenScopes, TrustTier, UserId,
};
use std::collections::BTreeSet;

const ACTIONS: &[Action] = &[
    HealthRead,
    SetupRead,
    SetupComplete,
    LoginPassword,
    LoginSecondFactor,
    LoginPasskey,
    LoginOidc,
    InviteAccept,
    DeviceRequest,
    DevicePoll,
    DeviceApprove,
    AccountRead,
    ProfileWrite,
    PasswordChange,
    SecondFactorWrite,
    PasskeyWrite,
    WebSessionRevoke,
    SignOut,
    TokenWrite,
    SshKeyWrite,
    NotificationPreferencesWrite,
    ConnectedAppWrite,
    InboxRead,
    InboxUpdate,
    EventsRead,
    Search,
    OrgCreate,
    OrgRead,
    OrgWrite,
    UserManage,
    InviteIssue,
    InstanceSettingsRead,
    InstanceSettingsWrite,
    RunnerManage,
    AgentKeyWrite,
    AuditRead,
    RunnerRegister,
    RunnerLease,
    RunnerReport,
    RepositoryCreate,
    RepositoryImport,
    RepositoryFork,
    RepositoryRead,
    RepositoryStar,
    RepositorySettingsRead,
    RepositorySettingsWrite,
    RepositoryAccessWrite,
    DeployKeyWrite,
    SecretWrite,
    WebhookRead,
    WebhookWrite,
    RepositoryArchive,
    RepositoryUnarchive,
    RepositoryTransfer,
    RepositoryDelete,
    RefFetch,
    RefCreate,
    RefUpdate,
    RefDelete,
    RefHold,
    WebCommit,
    LfsDownload,
    LfsUpload,
    LfsLock,
    LfsUnlock,
    PullRead,
    PullCreate,
    PullEdit,
    PullAutoMerge,
    PullViewed,
    PullRequestReview,
    CommentCreate,
    CommentPostAskReply,
    CommentManage,
    ThreadResolve,
    ReviewDraftWrite,
    PullApprove,
    PullRequestChanges,
    ReviewDismiss,
    ReviewSubmitAgent,
    PullApplySuggestion,
    PullResolveConflicts,
    PullUpdateBranch,
    PullMarkRead,
    PullRevert,
    QueueRead,
    QueueEnqueue,
    QueueRemove,
    QueueJump,
    QueuePause,
    QueueResume,
    QueueDryRun,
    QueueRetry,
    QueueEject,
    EmergencyMerge,
    PipelineRead,
    PipelineRun,
    PipelineRetry,
    PipelineCancel,
    RunApprove,
    EnvironmentRelease,
    CheckWrite,
    LogRead,
    ArtifactRead,
    SessionRead,
    SessionStart,
    SessionAttach,
    SessionReply,
    SessionInterrupt,
    SessionStop,
    SessionResume,
    SessionPushApprove,
    SessionPushDeny,
    StackRead,
    StackCreate,
    StackEdit,
    StackRestack,
    StackAutoMerge,
    IssueRead,
    IssueCreate,
    IssueEdit,
    IssueMetadataWrite,
    IssueAttachmentWrite,
    SavedViewWrite,
    ReleaseRead,
    ReleaseWrite,
    ReleasePublish,
    ReleaseAssetRead,
    ReleaseAssetUpload,
    QueueCandidateWrite,
    QueueLand,
    QueueAutoRevert,
    StackAutoRestack,
    RepositoryGc,
    SettingsCommit,
];

const _: () = {
    assert!(ACTIONS.len() == SettingsCommit as usize + 1);
    let mut i = 0;
    while i < ACTIONS.len() {
        assert!(ACTIONS[i] as usize == i);
        i += 1;
    }
};

fn entropy(tag: u8) -> [u8; 10] {
    [tag; 10]
}

const TIME: Timestamp = Timestamp::from_unix_micros(0);

fn user(tag: u8) -> UserId {
    UserId::from_timestamp(TIME, entropy(tag)).unwrap()
}

fn repo(tag: u8) -> RepoId {
    RepoId::from_timestamp(TIME, entropy(tag)).unwrap()
}

fn session(tag: u8) -> SessionId {
    SessionId::from_timestamp(TIME, entropy(tag)).unwrap()
}

fn job(tag: u8) -> JobId {
    JobId::from_timestamp(TIME, entropy(tag)).unwrap()
}

const SCOPES: [TokenScope; 8] = [
    TokenScope::Admin,
    TokenScope::ChecksWrite,
    TokenScope::InboxRead,
    TokenScope::Queue,
    TokenScope::RepoRead,
    TokenScope::RepoWrite,
    TokenScope::SessionsAttach,
    TokenScope::SessionsStart,
];

fn scopes(bits: u8) -> BTreeSet<TokenScope> {
    SCOPES
        .into_iter()
        .enumerate()
        .filter_map(|(n, scope)| (bits & (1 << n) != 0).then_some(scope))
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Anonymous,
    User,
    Token,
    Session,
    Reviewer,
    Job,
    DeployRead,
    DeployWrite,
    System(BraidComponent),
}

const KINDS: [Kind; 12] = [
    Kind::Anonymous,
    Kind::User,
    Kind::Token,
    Kind::Session,
    Kind::Reviewer,
    Kind::Job,
    Kind::DeployRead,
    Kind::DeployWrite,
    Kind::System(BraidComponent::Queue),
    Kind::System(BraidComponent::Restack),
    Kind::System(BraidComponent::Gc),
    Kind::System(BraidComponent::Settings),
];

const ROLES: [Option<RepositoryRole>; 4] = [None, Some(Reader), Some(Member), Some(Maintainer)];

fn actor(kind: Kind, scopes: BTreeSet<TokenScope>) -> Actor {
    let principal = user(1);
    let repository = repo(1);
    let worker = session(1);
    let agent = AgentId::from_timestamp(TIME, entropy(1)).unwrap();
    match kind {
        Kind::Anonymous => Actor::Anonymous,
        Kind::User => Actor::User { user: principal },
        Kind::Token => Actor::Token {
            user: principal,
            token: TokenId::from_timestamp(TIME, entropy(1)).unwrap(),
            scopes: TokenScopes {
                scopes,
                repositories: None,
            },
        },
        Kind::Session => Actor::Session {
            session: worker,
            agent,
            principal,
            grants: SessionGrants {
                repo: repository,
                branch_scope: Some("jonas/*".into()),
                push: PushRule::Allow,
            },
        },
        Kind::Reviewer => Actor::Reviewer {
            session: session(2),
            agent,
            repo: repository,
        },
        Kind::Job => Actor::Job {
            job: job(1),
            trust_tier: TrustTier::Protected,
            repo: repository,
            permissions: ["repo:read".into(), "release:asset:write".into()].into(),
        },
        Kind::DeployRead | Kind::DeployWrite => Actor::DeployKey {
            key: DeployKeyId::from_timestamp(TIME, entropy(1)).unwrap(),
            repo: repository,
            write: kind == Kind::DeployWrite,
        },
        Kind::System(component) => Actor::Braid { component },
    }
}

const PERSON: &[Action] = &[
    HealthRead,
    DeviceApprove,
    AccountRead,
    ProfileWrite,
    PasswordChange,
    SecondFactorWrite,
    PasskeyWrite,
    WebSessionRevoke,
    SignOut,
    TokenWrite,
    SshKeyWrite,
    NotificationPreferencesWrite,
    ConnectedAppWrite,
    InboxRead,
    InboxUpdate,
    EventsRead,
    SavedViewWrite,
    Search,
    OrgRead,
    OrgWrite,
    RepositoryCreate,
    RepositoryImport,
];
const ADMIN: &[Action] = &[
    UserManage,
    InviteIssue,
    InstanceSettingsRead,
    InstanceSettingsWrite,
    RunnerManage,
    AgentKeyWrite,
    AuditRead,
];
const PUBLIC_READ: &[Action] = &[
    RepositoryRead,
    RefFetch,
    LfsDownload,
    PullRead,
    IssueRead,
    StackRead,
    ReleaseRead,
    ReleaseAssetRead,
];
const READER: &[Action] = &[RepositoryStar, RepositoryFork, PullViewed, QueueRead];
const MEMBER: &[Action] = &[
    RefCreate,
    RefUpdate,
    RefDelete,
    RefHold,
    WebCommit,
    LfsUpload,
    LfsLock,
    LfsUnlock,
    PullCreate,
    PullEdit,
    PullAutoMerge,
    PullRequestReview,
    PullApprove,
    PullRequestChanges,
    ReviewDraftWrite,
    PullApplySuggestion,
    PullResolveConflicts,
    PullUpdateBranch,
    ThreadResolve,
    CommentCreate,
    CommentManage,
    QueueEnqueue,
    QueueRemove,
    PipelineRead,
    PipelineRun,
    PipelineRetry,
    CheckWrite,
    LogRead,
    ArtifactRead,
    SessionRead,
    SessionStart,
    SessionAttach,
    SessionReply,
    SessionInterrupt,
    SessionStop,
    SessionResume,
    SessionPushApprove,
    SessionPushDeny,
    StackCreate,
    StackEdit,
    StackRestack,
    StackAutoMerge,
    IssueCreate,
    IssueEdit,
    IssueAttachmentWrite,
    ReleaseWrite,
    ReleasePublish,
    ReleaseAssetUpload,
];
const MAINTAINER: &[Action] = &[
    RepositorySettingsRead,
    RepositorySettingsWrite,
    RepositoryAccessWrite,
    DeployKeyWrite,
    SecretWrite,
    WebhookRead,
    WebhookWrite,
    RepositoryArchive,
    RepositoryUnarchive,
    RepositoryTransfer,
    RepositoryDelete,
    ReviewDismiss,
    PullMarkRead,
    PullRevert,
    QueueJump,
    QueuePause,
    QueueResume,
    QueueDryRun,
    QueueRetry,
    QueueEject,
    PipelineCancel,
    RunApprove,
    EnvironmentRelease,
    IssueMetadataWrite,
];
const PREFLIGHT: &[Action] = &[
    HealthRead,
    SetupRead,
    SetupComplete,
    LoginPassword,
    LoginSecondFactor,
    LoginPasskey,
    LoginOidc,
    InviteAccept,
    DeviceRequest,
    DevicePoll,
];

fn repository_grants(role: Option<RepositoryRole>, action: Action) -> bool {
    let extra_grants: &[&[Action]] = match role {
        None => &[],
        Some(Reader) => &[PUBLIC_READ, READER],
        Some(Member) => &[PUBLIC_READ, READER, MEMBER],
        Some(Maintainer) => &[PUBLIC_READ, READER, MEMBER, MAINTAINER],
    };
    extra_grants.iter().any(|grants| grants.contains(&action))
}

fn token_grants(scopes: &BTreeSet<TokenScope>, action: Action) -> bool {
    use TokenScope::*;
    scopes.iter().any(|scope| match scope {
        Admin => {
            action == EmergencyMerge
                || ADMIN.contains(&action)
                || (MAINTAINER.contains(&action)
                    && ![
                        QueueJump,
                        QueuePause,
                        QueueResume,
                        QueueDryRun,
                        QueueRetry,
                        QueueEject,
                    ]
                    .contains(&action))
        }
        ChecksWrite => action == CheckWrite,
        InboxRead => [Action::InboxRead, EventsRead].contains(&action),
        Queue => [
            QueueEnqueue,
            QueueRemove,
            QueueJump,
            QueuePause,
            QueueResume,
            QueueDryRun,
            QueueRetry,
            QueueEject,
        ]
        .contains(&action),
        RepoRead => {
            PUBLIC_READ.contains(&action)
                || [
                    Search,
                    QueueRead,
                    PipelineRead,
                    LogRead,
                    ArtifactRead,
                    SessionRead,
                ]
                .contains(&action)
        }
        RepoWrite => {
            [RepositoryStar, PullViewed].contains(&action)
                || (MEMBER.contains(&action)
                    && ![
                        RefHold,
                        QueueEnqueue,
                        QueueRemove,
                        CheckWrite,
                        SessionStart,
                        SessionAttach,
                        SessionReply,
                        SessionInterrupt,
                        SessionStop,
                        SessionResume,
                        SessionPushApprove,
                        SessionPushDeny,
                        PipelineRead,
                        LogRead,
                        ArtifactRead,
                        SessionRead,
                    ]
                    .contains(&action))
        }
        SessionsAttach => action == SessionAttach,
        SessionsStart => action == SessionStart,
    })
}

fn reference(
    kind: Kind,
    role: Option<RepositoryRole>,
    admin: bool,
    public: bool,
    scopes: &BTreeSet<TokenScope>,
    action: Action,
) -> bool {
    let role = role.or(public.then_some(Reader));
    let human = PERSON.contains(&action)
        || (admin
            && (ADMIN.contains(&action) || (action == EmergencyMerge && role == Some(Maintainer))))
        || repository_grants(role, action);
    match kind {
        Kind::User => human && action != RefHold,
        Kind::Token => human && token_grants(scopes, action),
        Kind::Session => {
            (action == CommentPostAskReply && repository_grants(role, CommentCreate))
                || (human
                    && [
                        RepositoryRead,
                        RefFetch,
                        LfsDownload,
                        PullRead,
                        IssueRead,
                        StackRead,
                        PullCreate,
                        StackCreate,
                        PullAutoMerge,
                        QueueEnqueue,
                        RefCreate,
                        RefUpdate,
                        RefDelete,
                    ]
                    .contains(&action))
        }
        Kind::Anonymous => PREFLIGHT.contains(&action) || (public && PUBLIC_READ.contains(&action)),
        Kind::Reviewer => [RepositoryRead, RefFetch, PullRead, ReviewSubmitAgent].contains(&action),
        Kind::Job => {
            repository_grants(role, action) && [RefFetch, ReleaseAssetUpload].contains(&action)
        }
        Kind::DeployRead => action == RefFetch,
        Kind::DeployWrite => [RefFetch, RefCreate, RefUpdate, RefDelete].contains(&action),
        Kind::System(BraidComponent::Queue) => {
            [QueueCandidateWrite, QueueLand, QueueAutoRevert].contains(&action)
        }
        Kind::System(BraidComponent::Gc) => action == RepositoryGc,
        Kind::System(BraidComponent::Restack) => {
            action == StackAutoRestack && repository_grants(role, RefUpdate)
        }
        Kind::System(BraidComponent::Settings) => {
            action == SettingsCommit && role == Some(Maintainer)
        }
    }
}

fn target(action: Action, role: Option<RepositoryRole>, public: bool) -> Target {
    use RepositoryTarget as Child;
    let principal = user(1);
    let organization = Organization {
        id: braid_types::OrgId::from_timestamp(TIME, entropy(1)).unwrap(),
        membership: Some((principal, OrganizationRole::Owner)),
    };
    let repository = Repository {
        id: repo(1),
        membership: role.map(|role| (principal, role)),
        signed_in_read: false,
        public,
        anonymous_access: public,
        reader_comments: false,
        archived: false,
    };
    match action {
        SetupRead | SetupComplete => Target::Setup(Setup::FreshWithToken),
        LoginPassword => Target::SignIn(SignIn::Password),
        LoginSecondFactor => Target::SignIn(SignIn::SecondFactor),
        LoginPasskey => Target::SignIn(SignIn::Passkey),
        LoginOidc => Target::SignIn(SignIn::Oidc),
        InviteAccept => Target::SignIn(SignIn::Invite),
        DeviceRequest => Target::SignIn(SignIn::DeviceRequest),
        DevicePoll => Target::SignIn(SignIn::DevicePoll),
        DeviceApprove => Target::SignIn(SignIn::DeviceApproval(principal)),
        HealthRead
        | Search
        | UserManage
        | InviteIssue
        | InstanceSettingsRead
        | InstanceSettingsWrite
        | RunnerManage
        | AgentKeyWrite
        | AuditRead
        | OrgCreate
        | RunnerRegister
        | RunnerLease
        | RunnerReport => Target::Instance,
        OrgRead | OrgWrite => Target::Organization(organization),
        RepositoryCreate | RepositoryImport => Target::Namespace(Owner::Organization(organization)),
        AccountRead
        | ProfileWrite
        | PasswordChange
        | SecondFactorWrite
        | PasskeyWrite
        | WebSessionRevoke
        | SignOut
        | TokenWrite
        | SshKeyWrite
        | NotificationPreferencesWrite
        | ConnectedAppWrite
        | InboxRead
        | InboxUpdate
        | EventsRead
        | SavedViewWrite => Target::Account(principal),
        _ => {
            let detail = match action {
                RepositoryFork | RepositoryTransfer => Child::Destination(Owner::User(principal)),
                RefCreate | RefUpdate | RefDelete | RefHold | WebCommit | PullApplySuggestion
                | PullResolveConflicts | PullUpdateBranch | StackAutoRestack => {
                    Child::Ref(RefAccess {
                        rule_allows: true,
                        session_branch_matches: true,
                        held_push_approved: false,
                    })
                }
                LfsUnlock | CommentManage => Child::Owned(principal),
                CommentPostAskReply => Child::AskThread(session(1)),
                PullEdit | PullAutoMerge | PullRequestReview | PullApprove | PullRequestChanges
                | ReviewDraftWrite | ThreadResolve | PullViewed | ReviewDismiss | PullMarkRead
                | PullRevert | RunApprove | ReviewSubmitAgent | QueueEnqueue | EmergencyMerge
                | StackAutoMerge => Child::Pull(PullAccess {
                    author: Some(if action == PullApprove {
                        user(2)
                    } else {
                        principal
                    }),
                    authoring_session: Some(session(1)),
                    assigned_reviewer: Some(session(2)),
                    session_auto_merge_allowed: true,
                    session_auto_merge_armed: true,
                }),
                QueueRemove | QueueJump => Child::QueueEntry {
                    author: Some(principal),
                    jump_allowed: true,
                },
                SessionStart => Child::SessionStart,
                SessionAttach | SessionReply | SessionInterrupt | SessionStop | SessionResume
                | SessionPushApprove | SessionPushDeny => Child::Session(principal),
                ReleaseRead | ReleaseWrite | ReleasePublish | ReleaseAssetRead
                | ReleaseAssetUpload => Child::Release { draft: false },
                _ => Child::Repository,
            };
            Target::Repository(repository, detail)
        }
    }
}

fn resource(
    action: Action,
    role: Option<RepositoryRole>,
    admin: bool,
    public: bool,
) -> Resource<'static> {
    let principal = Principal {
        user: user(1),
        instance_admin: admin,
    };
    Resource {
        target: target(action, role, public),
        principal: Some(principal),
        session: Some(SessionAccess {
            session: session(1),
            work: action != CommentPostAskReply,
            may_open_stacks: true,
        }),
        job: Some(JobAccess {
            job: job(1),
            principal,
            trust_tier: TrustTier::Protected,
            policy_allowlist: &[RefFetch, ReleaseAssetUpload],
            tier_allowlist: &[RefFetch, ReleaseAssetUpload],
        }),
    }
}

#[test]
fn wa_3_all_actor_role_scope_action_cells_match_the_reference() {
    let mut witnessed_allow = BTreeSet::new();
    for public in [false, true] {
        for admin in [false, true] {
            for role in ROLES {
                let fixtures: Vec<_> = ACTIONS
                    .iter()
                    .map(|&action| resource(action, role, admin, public))
                    .collect();
                for kind in KINDS {
                    for bits in u8::MIN..=u8::MAX {
                        let scopes = scopes(bits);
                        let actor = actor(kind, scopes.clone());
                        for (&action, fixture) in ACTIONS.iter().zip(&fixtures) {
                            let actual = decide(&actor, action, fixture) == Decision::Allow;
                            assert_eq!(
                                actual,
                                reference(kind, role, admin, public, &scopes, action),
                                "{kind:?} {role:?} admin={admin} public={public} scopes={scopes:?} {action:?}"
                            );
                            if actual {
                                witnessed_allow.insert(action);
                            }
                        }
                    }
                }
            }
        }
    }
    let never_allowed: Vec<_> = ACTIONS
        .iter()
        .copied()
        .filter(|a| !witnessed_allow.contains(a))
        .collect();
    assert_eq!(
        never_allowed,
        [
            OrgCreate,
            RunnerRegister,
            RunnerLease,
            RunnerReport,
            RefHold
        ]
    );
}

#[test]
fn wa_3_login_actions_require_their_own_precondition() {
    for &action in PREFLIGHT.iter().filter(|&&action| action != HealthRead) {
        let loaded = resource(action, None, false, false);
        assert_eq!(decide(&Actor::Anonymous, action, &loaded), Decision::Allow);
        for &other in PREFLIGHT {
            // The two setup operations intentionally share a gate.
            if action != other
                && !([SetupRead, SetupComplete].contains(&action)
                    && [SetupRead, SetupComplete].contains(&other))
            {
                assert_eq!(decide(&Actor::Anonymous, other, &loaded), Decision::Deny);
            }
        }
        for closed in [
            Target::Setup(Setup::Unavailable),
            Target::SignIn(SignIn::Unavailable),
        ] {
            assert_eq!(
                decide(&Actor::Anonymous, action, &Resource::new(closed)),
                Decision::Deny
            );
        }
    }
}

#[test]
fn wa_3_role_and_scope_are_distinct_and_subjects_must_match() {
    let admin = actor(Kind::User, BTreeSet::new());
    let loaded = resource(UserManage, None, true, false);
    assert_eq!(decide(&admin, UserManage, &loaded), Decision::Allow);
    let mut loaded = resource(AccountRead, None, true, false);
    loaded.target = Target::Account(user(2));
    assert_eq!(decide(&admin, AccountRead, &loaded), Decision::Deny);
    loaded.target = Target::SignIn(SignIn::DeviceApproval(user(2)));
    assert_eq!(decide(&admin, DeviceApprove, &loaded), Decision::Deny);

    let loaded = resource(SecretWrite, Some(Member), true, false);
    let token = actor(Kind::Token, [TokenScope::Admin].into());
    assert_eq!(decide(&token, SecretWrite, &loaded), Decision::Deny);
    let loaded = resource(SecretWrite, Some(Maintainer), false, false);
    let token = actor(
        Kind::Token,
        [TokenScope::RepoRead, TokenScope::RepoWrite].into(),
    );
    assert_eq!(decide(&token, SecretWrite, &loaded), Decision::Deny);
    let mut token = actor(Kind::Token, [TokenScope::Admin].into());
    assert_eq!(decide(&token, SecretWrite, &loaded), Decision::Allow);
    if let Actor::Token { scopes, .. } = &mut token {
        scopes.repositories = Some(BTreeSet::new());
    }
    assert_eq!(decide(&token, SecretWrite, &loaded), Decision::Deny);
}

#[test]
fn wa_3_emergency_merge_requires_both_live_roles() {
    let actor = actor(Kind::User, BTreeSet::new());
    let mut loaded = resource(EmergencyMerge, Some(Maintainer), false, false);
    assert_eq!(decide(&actor, EmergencyMerge, &loaded), Decision::Deny);

    loaded.principal.as_mut().unwrap().instance_admin = true;
    assert_eq!(decide(&actor, EmergencyMerge, &loaded), Decision::Allow);
    for role in [Some(Member), Some(Reader), None] {
        let Target::Repository(repo, _) = &mut loaded.target else {
            unreachable!()
        };
        repo.membership = role.map(|role| (user(1), role));
        assert_eq!(decide(&actor, EmergencyMerge, &loaded), Decision::Deny);
    }
    assert_eq!(decide(&actor, PullRead, &loaded), Decision::Deny);
}

#[test]
fn ad_10_missing_objects_and_unreadable_parents_map_to_the_same_error() {
    use braid_types::ErrorCode::{Forbidden, NotFound};
    let actor = actor(Kind::User, BTreeSet::new());
    let private = resource(RepositoryRead, None, true, false);
    let parent = decide(&actor, RepositoryRead, &private);
    assert_eq!(parent, Decision::Deny);
    let denied = decide(&actor, IssueEdit, &private);
    assert_eq!(
        visible_result(Some(denied), parent),
        visible_result(None, parent)
    );
    assert_eq!(visible_result(Some(denied), parent), Err(NotFound));

    let readable = resource(RepositoryRead, Some(Reader), false, false);
    let parent = decide(&actor, RepositoryRead, &readable);
    assert_eq!(
        visible_result(Some(decide(&actor, IssueEdit, &readable)), parent),
        Err(Forbidden)
    );
    assert_eq!(visible_result(None, parent), Err(NotFound));

    let mut draft = resource(ReleaseAssetRead, Some(Reader), false, false);
    if let Target::Repository(_, child) = &mut draft.target {
        *child = RepositoryTarget::Release { draft: true };
    }
    let parent = decide(&actor, ReleaseRead, &draft);
    assert_eq!(visible_result(Some(parent), parent), Err(NotFound));
    assert_eq!(
        visible_result(Some(decide(&actor, ReleaseAssetRead, &draft)), parent),
        Err(NotFound)
    );

    let emergency = resource(EmergencyMerge, None, true, false);
    let parent = decide(&actor, PullRead, &emergency);
    assert_eq!(
        visible_result(Some(decide(&actor, EmergencyMerge, &emergency)), parent),
        Err(NotFound)
    );
}

#[test]
fn wa_15_repository_and_session_bindings_do_not_transfer() {
    let read = resource(RefFetch, Some(Member), false, false);
    let mut wrong_repo = read;
    if let Target::Repository(repo_access, _) = &mut wrong_repo.target {
        repo_access.id = repo(2);
    }
    for kind in [
        Kind::Session,
        Kind::Reviewer,
        Kind::Job,
        Kind::DeployRead,
        Kind::DeployWrite,
    ] {
        let actor = actor(kind, BTreeSet::new());
        assert_eq!(decide(&actor, RefFetch, &read), Decision::Allow);
        assert_eq!(
            decide(&actor, RefFetch, &wrong_repo),
            Decision::Deny,
            "{kind:?}"
        );
    }

    let worker = actor(Kind::Session, BTreeSet::new());
    let mut reply = resource(CommentPostAskReply, Some(Member), false, false);
    assert_eq!(
        decide(&worker, CommentPostAskReply, &reply),
        Decision::Allow
    );
    assert_eq!(decide(&worker, CommentCreate, &reply), Decision::Deny);
    if let Target::Repository(_, child) = &mut reply.target {
        *child = RepositoryTarget::AskThread(session(2));
    }
    assert_eq!(decide(&worker, CommentPostAskReply, &reply), Decision::Deny);

    let reviewer = actor(Kind::Reviewer, BTreeSet::new());
    let mut pull = resource(ReviewSubmitAgent, None, false, false);
    assert_eq!(decide(&reviewer, ReviewSubmitAgent, &pull), Decision::Allow);
    if let Target::Repository(_, RepositoryTarget::Pull(pull)) = &mut pull.target {
        pull.authoring_session = Some(session(2));
    }
    assert_eq!(decide(&reviewer, ReviewSubmitAgent, &pull), Decision::Deny);
}

#[test]
fn wa_15_live_roles_and_archive_rules_override_credentials() {
    let actor = actor(Kind::User, BTreeSet::new());
    let mut loaded = resource(RefUpdate, Some(Maintainer), false, false);
    assert_eq!(decide(&actor, RefUpdate, &loaded), Decision::Allow);
    let Target::Repository(mut repository, detail) = loaded.target else {
        unreachable!()
    };
    repository.archived = true;
    loaded.target = Target::Repository(repository, detail);
    assert_eq!(decide(&actor, RefUpdate, &loaded), Decision::Deny);
    assert_eq!(decide(&actor, RepositoryRead, &loaded), Decision::Allow);
    assert_eq!(
        decide(&actor, RepositoryUnarchive, &loaded),
        Decision::Allow
    );

    repository.archived = false;
    repository.membership = Some((user(2), Maintainer));
    repository.signed_in_read = true;
    repository.reader_comments = true;
    loaded.target = Target::Repository(repository, detail);
    assert_eq!(decide(&actor, RefUpdate, &loaded), Decision::Deny);
    assert_eq!(decide(&actor, CommentCreate, &loaded), Decision::Allow);
    assert_eq!(
        decide(&Actor::Anonymous, RepositoryRead, &loaded),
        Decision::Deny
    );
    repository.public = true;
    loaded.target = Target::Repository(repository, detail);
    assert_eq!(
        decide(&Actor::Anonymous, RepositoryRead, &loaded),
        Decision::Deny
    );
    repository.public = false;
    repository.anonymous_access = true;
    loaded.target = Target::Repository(repository, detail);
    assert_eq!(
        decide(&Actor::Anonymous, RepositoryRead, &loaded),
        Decision::Deny
    );
    repository.public = true;
    loaded.target = Target::Repository(repository, detail);
    assert_eq!(
        decide(&Actor::Anonymous, RepositoryRead, &loaded),
        Decision::Allow
    );
    assert_eq!(
        decide(&Actor::Anonymous, CommentCreate, &loaded),
        Decision::Deny
    );
    loaded.principal = Some(Principal {
        user: user(2),
        instance_admin: true,
    });
    assert_eq!(decide(&actor, RepositoryRead, &loaded), Decision::Deny);
}

#[test]
fn ci_12_job_fetch_needs_each_gate_even_when_other_gates_allow_it() {
    let actor = actor(Kind::Job, BTreeSet::new());
    let loaded = resource(RefFetch, Some(Member), true, false);
    assert_eq!(decide(&actor, RefFetch, &loaded), Decision::Allow);
    let access = loaded.job.unwrap();
    for restriction in [
        None,
        Some(JobAccess {
            job: job(2),
            ..access
        }),
        Some(JobAccess {
            policy_allowlist: &[],
            ..access
        }),
        Some(JobAccess {
            tier_allowlist: &[],
            ..access
        }),
    ] {
        assert_eq!(
            decide(
                &actor,
                RefFetch,
                &Resource {
                    job: restriction,
                    ..loaded
                }
            ),
            Decision::Deny
        );
    }
    let mut actor = actor;
    if let Actor::Job { permissions, .. } = &mut actor {
        permissions.remove("repo:read");
    }
    assert_eq!(decide(&actor, RefFetch, &loaded), Decision::Deny);
}

// These properties have finite inputs. Sweep every combination rather than
// sampling, and include the bitset in a failure so the exact case is replayable.
fn flags<const N: usize>() -> impl Iterator<Item = [bool; N]> {
    (0..1usize << N).map(|bits| std::array::from_fn(|n| bits & (1 << n) != 0))
}

#[test]
fn wa_15_token_allowlists_only_narrow_live_authority() {
    for role in ROLES {
        for case @ [admin, public, revoked, same_repo] in flags() {
            let fixtures: Vec<_> = ACTIONS
                .iter()
                .map(|&action| {
                    let mut loaded = resource(action, role, admin, public);
                    if revoked {
                        loaded.principal = None;
                    }
                    loaded
                })
                .collect();
            for bits in u8::MIN..=u8::MAX {
                let scopes = scopes(bits);
                let mut token = actor(Kind::Token, scopes.clone());
                if let Actor::Token { scopes, .. } = &mut token {
                    scopes.repositories = Some([repo(if same_repo { 1 } else { 2 })].into());
                }
                for (&action, loaded) in ACTIONS.iter().zip(&fixtures) {
                    let expected = !revoked
                        && same_repo
                        && matches!(loaded.target, Target::Repository(..))
                        && reference(Kind::Token, role, admin, public, &scopes, action);
                    assert_eq!(
                        decide(&token, action, loaded) == Decision::Allow,
                        expected,
                        "{action:?} {role:?} {scopes:?} {case:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn wa_15_session_grants_only_narrow_live_authority() {
    for role in ROLES {
        for case @ [
            admin,
            public,
            revoked,
            same_repo,
            has_branch,
            matches_branch,
            work,
            policy,
            approved,
        ] in flags()
        {
            for push in [PushRule::Allow, PushRule::Ask, PushRule::Never] {
                let scopes = BTreeSet::new();
                let mut worker = actor(Kind::Session, scopes.clone());
                if let Actor::Session { grants, .. } = &mut worker {
                    grants.repo = repo(if same_repo { 1 } else { 2 });
                    grants.branch_scope = has_branch.then(|| "jonas/*".into());
                    grants.push = push;
                }
                for &action in ACTIONS {
                    let mut loaded = resource(action, role, admin, public);
                    if revoked {
                        loaded.principal = None;
                    }
                    loaded.session = Some(SessionAccess {
                        session: session(1),
                        work,
                        may_open_stacks: policy,
                    });
                    if let Target::Repository(_, RepositoryTarget::Ref(reference)) =
                        &mut loaded.target
                    {
                        reference.session_branch_matches = matches_branch;
                        reference.held_push_approved = approved;
                    }
                    if let Target::Repository(_, RepositoryTarget::Pull(pull)) = &mut loaded.target
                    {
                        pull.session_auto_merge_armed = approved;
                        pull.session_auto_merge_allowed = policy;
                    }
                    let expected = !revoked
                        && same_repo
                        && match action {
                            RefHold => {
                                work && has_branch
                                    && matches_branch
                                    && push == PushRule::Ask
                                    && repository_grants(role, RefUpdate)
                            }
                            RefCreate | RefUpdate | RefDelete => {
                                work && has_branch
                                    && matches_branch
                                    && (push == PushRule::Allow
                                        || (push == PushRule::Ask && approved))
                                    && repository_grants(role, RefUpdate)
                            }
                            PullAutoMerge | QueueEnqueue | StackCreate => {
                                work && policy
                                    && (action != QueueEnqueue || approved)
                                    && repository_grants(role, action)
                            }
                            PullCreate => work && repository_grants(role, action),
                            CommentPostAskReply => !work && repository_grants(role, CommentCreate),
                            _ => reference(Kind::Session, role, admin, public, &scopes, action),
                        };
                    assert_eq!(
                        decide(&worker, action, &loaded) == Decision::Allow,
                        expected,
                        "{action:?} {role:?} {push:?} {case:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn ci_12_job_authority_is_the_intersection() {
    let job_actions = [RefFetch, ReleaseAssetUpload];
    for role in ROLES {
        for tier in [
            TrustTier::Protected,
            TrustTier::Candidate,
            TrustTier::Member,
            TrustTier::Untrusted,
        ] {
            for state @ [
                fetch_policy,
                upload_policy,
                fetch_tier,
                upload_tier,
                fetch_declared,
                upload_declared,
                lease,
                same_repo,
                correct_tier,
                public,
            ] in flags()
            {
                let subset = |bits: [bool; 2]| {
                    job_actions
                        .into_iter()
                        .zip(bits)
                        .filter_map(|(action, allow)| allow.then_some(action))
                        .collect::<Vec<_>>()
                };
                let policy_allowlist = subset([fetch_policy, upload_policy]);
                let tier_allowlist = subset([fetch_tier, upload_tier]);
                let mut permissions: BTreeSet<_> = ["checks:write".into(), "admin".into()].into();
                if fetch_declared {
                    permissions.insert("repo:read".into());
                }
                if upload_declared {
                    permissions.insert("release:asset:write".into());
                }
                let actor = Actor::Job {
                    job: job(1),
                    trust_tier: tier,
                    repo: repo(if same_repo { 1 } else { 2 }),
                    permissions,
                };
                for &action in ACTIONS {
                    let mut loaded = resource(action, role, true, public);
                    loaded.job = lease.then(|| JobAccess {
                        trust_tier: if correct_tier {
                            tier
                        } else if tier == TrustTier::Protected {
                            TrustTier::Member
                        } else {
                            TrustTier::Protected
                        },
                        policy_allowlist: &policy_allowlist,
                        tier_allowlist: &tier_allowlist,
                        ..loaded.job.unwrap()
                    });
                    let effective = role.or(public.then_some(Reader));
                    let expected = lease
                        && same_repo
                        && correct_tier
                        && repository_grants(effective, action)
                        && match action {
                            RefFetch => fetch_policy && fetch_tier && fetch_declared,
                            ReleaseAssetUpload => {
                                upload_policy
                                    && upload_tier
                                    && upload_declared
                                    && tier == TrustTier::Protected
                            }
                            _ => false,
                        };
                    assert_eq!(
                        decide(&actor, action, &loaded) == Decision::Allow,
                        expected,
                        "{action:?} {role:?} {tier:?} {state:?}"
                    );
                }
            }
        }
    }
}
