use crate::{
    Action, OrganizationRole, Owner, Principal, RepositoryRole, RepositoryTarget, Resource, Setup,
    SignIn, Target,
};
use braid_types::{Actor, BraidComponent, ErrorCode, PushRule, TokenScope, TrustTier, UserId};

/// The result of applying the role table and the credential's restrictions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// The role and credential authorize the action.
    Allow,
    /// Some required authority is absent.
    Deny,
}

/// Turn a missing target or a denial against an unreadable parent into the
/// same `NotFound` code. Use `decide` with the same actor to check visibility
/// at the narrowest read boundary, such as a draft release rather than its
/// repository. Use a single response path for `NotFound`, including body and
/// headers.
pub fn visible_result(decision: Option<Decision>, parent_read: Decision) -> Result<(), ErrorCode> {
    match (decision, parent_read) {
        (Some(Decision::Allow), _) => Ok(()),
        (Some(Decision::Deny), Decision::Allow) => Err(ErrorCode::Forbidden),
        (Some(Decision::Deny), Decision::Deny) | (None, _) => Err(ErrorCode::NotFound),
    }
}

/// Evaluate an action against the live target and the authenticated actor.
/// Do not reuse a decision for another actor, target, ref or transaction.
pub fn decide(actor: &Actor, action: Action, resource: &Resource<'_>) -> Decision {
    let allowed = Role::load(actor, resource)
        .and_then(|role| role_permission(role, action, resource.target))
        .is_some_and(|permission| credential_allows(actor, action, resource, permission));
    if allowed {
        Decision::Allow
    } else {
        Decision::Deny
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Anonymous,
    Person(Principal),
    Job(Principal),
    DeployKey { write: bool },
    Reviewer,
    System(BraidComponent, Option<Principal>),
}

impl Role {
    fn load(actor: &Actor, resource: &Resource<'_>) -> Option<Self> {
        Some(match *actor {
            Actor::User { user }
            | Actor::Token { user, .. }
            | Actor::Session {
                principal: user, ..
            } => Self::Person(
                resource
                    .principal
                    .filter(|principal| principal.user == user)?,
            ),
            Actor::Job {
                job, trust_tier, ..
            } => {
                let access = resource
                    .job
                    .filter(|access| access.job == job && access.trust_tier == trust_tier)?;
                Self::Job(access.principal)
            }
            Actor::DeployKey { write, .. } => Self::DeployKey { write },
            Actor::Reviewer { .. } => Self::Reviewer,
            Actor::Braid { component, .. } => Self::System(component, resource.principal),
            Actor::Anonymous => Self::Anonymous,
        })
    }

    fn user(self) -> Option<UserId> {
        match self {
            Self::Person(principal) | Self::Job(principal) | Self::System(_, Some(principal)) => {
                Some(principal.user)
            }
            Self::Anonymous | Self::DeployKey { .. } | Self::Reviewer | Self::System(_, None) => {
                None
            }
        }
    }

    fn repository_role(self, target: Target) -> Option<RepositoryRole> {
        let repo = target.repository()?;
        let public_read = repo.public && repo.anonymous_access;
        match self {
            Self::Person(_) | Self::Job(_) | Self::System(_, Some(_)) => repo
                .membership
                .filter(|(user, _)| Some(*user) == self.user())
                .map(|(_, role)| role)
                .or_else(|| (repo.signed_in_read || public_read).then_some(RepositoryRole::Reader)),
            Self::Anonymous => public_read.then_some(RepositoryRole::Reader),
            Self::DeployKey { write: true } => Some(RepositoryRole::Member),
            Self::DeployKey { write: false } | Self::Reviewer => Some(RepositoryRole::Reader),
            Self::System(_, None) => None,
        }
    }
}

struct Permission {
    token_scope: Option<TokenScope>,
}

fn permit(allowed: bool, token_scope: Option<TokenScope>) -> Option<Permission> {
    allowed.then_some(Permission { token_scope })
}

// This pattern deliberately needs updating when a role or system component is added.
macro_rules! supported_roles {
    () => {
        Role::Anonymous
            | Role::Person(_)
            | Role::Job(_)
            | Role::DeployKey { .. }
            | Role::Reviewer
            | Role::System(
                BraidComponent::Queue
                    | BraidComponent::Restack
                    | BraidComponent::Gc
                    | BraidComponent::Settings,
                _,
            )
    };
}

fn role_permission(role: Role, action: Action, target: Target) -> Option<Permission> {
    use Action::*;
    use RepositoryRole::{Maintainer, Member, Reader};
    use RepositoryTarget as Child;

    let (reader, member, maintainer) = match role.repository_role(target) {
        None => (false, false, false),
        Some(Reader) => (true, false, false),
        Some(Member) => (true, true, false),
        Some(Maintainer) => (true, true, true),
    };
    let writable = target.repository().is_some_and(|repo| !repo.archived);
    let person = matches!(role, Role::Person(_));
    let admin = matches!(
        role,
        Role::Person(Principal {
            instance_admin: true,
            ..
        })
    );
    let instance = target == Target::Instance;
    let subject = |user| person && role.user() == Some(user);
    let own_account = matches!(target, Target::Account(user) if subject(user));
    let child = target.detail();
    let owner = |owner| match owner {
        Owner::User(user) => subject(user),
        Owner::Organization(org) => {
            matches!(org.membership, Some((user, OrganizationRole::Owner)) if subject(user))
        }
    };
    let own_session = matches!(child, Some(Child::Session(user)) if subject(user));
    let own_child = matches!(child, Some(Child::Owned(user)) if subject(user));
    let ref_allowed = matches!(child, Some(Child::Ref(access)) if access.rule_allows);
    let pull = matches!(child, Some(Child::Pull(_)));
    let release = matches!(child, Some(Child::Release { .. }));
    let can_comment = member
        || (reader && person && target.repository().is_some_and(|repo| repo.reader_comments));
    let repo_read = |allowed| permit(allowed, Some(TokenScope::RepoRead));
    let repo_write = |allowed| permit(writable && allowed, Some(TokenScope::RepoWrite));
    let manage_repo = |allowed| permit(writable && maintainer && allowed, Some(TokenScope::Admin));
    let queue_write = |allowed| permit(writable && allowed, Some(TokenScope::Queue));

    // Name every role and action, including closed cells.
    match (role, action) {
        (supported_roles!(), HealthRead) => permit(
            instance && matches!(role, Role::Person(_) | Role::Anonymous),
            None,
        ),
        (Role::Anonymous, SetupRead | SetupComplete) => {
            permit(target == Target::Setup(Setup::FreshWithToken), None)
        }
        (Role::Anonymous, LoginPassword) => {
            permit(target == Target::SignIn(SignIn::Password), None)
        }
        (Role::Anonymous, LoginSecondFactor) => {
            permit(target == Target::SignIn(SignIn::SecondFactor), None)
        }
        (Role::Anonymous, LoginPasskey) => permit(target == Target::SignIn(SignIn::Passkey), None),
        (Role::Anonymous, LoginOidc) => permit(target == Target::SignIn(SignIn::Oidc), None),
        (Role::Anonymous, InviteAccept) => permit(target == Target::SignIn(SignIn::Invite), None),
        (Role::Anonymous, DeviceRequest) => {
            permit(target == Target::SignIn(SignIn::DeviceRequest), None)
        }
        (Role::Anonymous, DevicePoll) => permit(target == Target::SignIn(SignIn::DevicePoll), None),
        (
            Role::Person(_)
            | Role::Job(_)
            | Role::DeployKey { .. }
            | Role::Reviewer
            | Role::System(..),
            SetupRead | SetupComplete | LoginPassword | LoginSecondFactor | LoginPasskey
            | LoginOidc | InviteAccept | DeviceRequest | DevicePoll,
        ) => None,
        (supported_roles!(), DeviceApprove) => permit(
            matches!(target, Target::SignIn(SignIn::DeviceApproval(user)) if subject(user)),
            None,
        ),
        (
            supported_roles!(),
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
            | InboxUpdate
            | SavedViewWrite,
        ) => permit(own_account, None),
        (supported_roles!(), InboxRead | EventsRead) => {
            permit(own_account, Some(TokenScope::InboxRead))
        }
        (supported_roles!(), Search) => permit(instance && person, Some(TokenScope::RepoRead)),
        (supported_roles!(), OrgRead) => permit(
            matches!(target, Target::Organization(org) if org.membership.is_some_and(|(user, _)| subject(user))),
            None,
        ),
        (supported_roles!(), OrgWrite) => permit(
            matches!(target, Target::Organization(org) if owner(Owner::Organization(org))),
            None,
        ),
        (
            supported_roles!(),
            UserManage
            | InviteIssue
            | InstanceSettingsRead
            | InstanceSettingsWrite
            | RunnerManage
            | AgentKeyWrite
            | AuditRead,
        ) => permit(instance && admin, Some(TokenScope::Admin)),
        // No live runner actor or organization creation policy is defined by §6.
        (supported_roles!(), OrgCreate | RunnerRegister | RunnerLease | RunnerReport) => None,
        (supported_roles!(), RepositoryCreate | RepositoryImport) => permit(
            matches!(target, Target::Namespace(destination) if owner(destination)),
            None,
        ),
        (supported_roles!(), RepositoryFork) => permit(
            reader && matches!(child, Some(Child::Destination(destination)) if owner(destination)),
            None,
        ),
        (supported_roles!(), RepositoryTransfer) => manage_repo(
            matches!(child, Some(Child::Destination(destination)) if owner(destination)),
        ),
        (
            supported_roles!(),
            RepositoryRead | RefFetch | LfsDownload | PullRead | IssueRead | StackRead,
        ) => repo_read(reader),
        (supported_roles!(), RepositoryStar) => repo_write(reader && person),
        (supported_roles!(), RepositorySettingsRead | WebhookRead) => {
            permit(maintainer, Some(TokenScope::Admin))
        }
        (
            supported_roles!(),
            RepositorySettingsWrite
            | RepositoryAccessWrite
            | DeployKeyWrite
            | SecretWrite
            | WebhookWrite
            | RepositoryArchive
            | RepositoryDelete
            | IssueMetadataWrite,
        ) => manage_repo(true),
        (supported_roles!(), RepositoryUnarchive) => permit(maintainer, Some(TokenScope::Admin)),
        (
            supported_roles!(),
            RefCreate | RefUpdate | RefDelete | RefHold | WebCommit | PullApplySuggestion
            | PullResolveConflicts | PullUpdateBranch,
        ) => repo_write(member && ref_allowed),
        (
            supported_roles!(),
            LfsUpload | LfsLock | PullCreate | StackCreate | StackEdit | StackRestack | IssueCreate
            | IssueEdit | IssueAttachmentWrite,
        ) => repo_write(member),
        (supported_roles!(), LfsUnlock | CommentManage) => repo_write(
            matches!(child, Some(Child::Owned(_))) && (maintainer || (member && own_child)),
        ),
        (supported_roles!(), PullEdit) => repo_write(matches!(child, Some(Child::Pull(pull))
            if maintainer || (member && pull.author.is_some() && pull.author == role.user()))),
        (supported_roles!(), PullApprove) => repo_write(
            member
                && matches!(child, Some(Child::Pull(pull))
            if pull.authoring_session.is_some() || pull.author != role.user()),
        ),
        (
            supported_roles!(),
            PullAutoMerge | PullRequestReview | PullRequestChanges | ReviewDraftWrite
            | ThreadResolve | StackAutoMerge,
        ) => repo_write(member && pull),
        (supported_roles!(), PullViewed) => repo_write(reader && person && pull),
        (supported_roles!(), CommentCreate) => repo_write(can_comment),
        (supported_roles!(), CommentPostAskReply) => permit(
            writable && can_comment && matches!(child, Some(Child::AskThread(_))),
            None,
        ),
        (Role::Reviewer, ReviewSubmitAgent) => permit(writable && pull, None),
        (
            Role::Anonymous
            | Role::Person(_)
            | Role::Job(_)
            | Role::DeployKey { .. }
            | Role::System(..),
            ReviewSubmitAgent,
        ) => None,
        (supported_roles!(), ReviewDismiss | PullMarkRead | PullRevert | RunApprove) => {
            manage_repo(pull)
        }
        (supported_roles!(), QueueRead) => repo_read(reader && role != Role::Anonymous),
        (supported_roles!(), QueueEnqueue) => queue_write(member && pull),
        (supported_roles!(), QueueRemove) => {
            queue_write(matches!(child, Some(Child::QueueEntry { author, .. })
            if maintainer || (member && author.is_some() && author == role.user())))
        }
        (supported_roles!(), QueueJump) => queue_write(
            maintainer
                && matches!(
                    child,
                    Some(Child::QueueEntry {
                        jump_allowed: true,
                        ..
                    })
                ),
        ),
        (supported_roles!(), QueuePause | QueueResume | QueueDryRun | QueueRetry | QueueEject) => {
            queue_write(maintainer)
        }
        (supported_roles!(), EmergencyMerge) => manage_repo(pull && admin),
        (supported_roles!(), PipelineRead | LogRead | ArtifactRead | SessionRead) => {
            repo_read(member)
        }
        (supported_roles!(), PipelineRun | PipelineRetry) => repo_write(member),
        (supported_roles!(), PipelineCancel | EnvironmentRelease) => manage_repo(true),
        (supported_roles!(), CheckWrite) => {
            permit(writable && member, Some(TokenScope::ChecksWrite))
        }
        (supported_roles!(), SessionStart) => permit(
            writable && member && child == Some(Child::SessionStart),
            Some(TokenScope::SessionsStart),
        ),
        (supported_roles!(), SessionAttach) => permit(
            writable && member && own_session,
            Some(TokenScope::SessionsAttach),
        ),
        (
            supported_roles!(),
            SessionReply | SessionInterrupt | SessionStop | SessionResume | SessionPushApprove
            | SessionPushDeny,
        ) => permit(writable && member && own_session, None),
        (supported_roles!(), ReleaseRead | ReleaseAssetRead) => match child {
            Some(Child::Release { draft: true }) => repo_read(member),
            Some(Child::Release { draft: false }) => repo_read(reader),
            _ => None,
        },
        (supported_roles!(), ReleaseWrite | ReleasePublish | ReleaseAssetUpload) => {
            repo_write(member && release)
        }
        (supported_roles!(), QueueCandidateWrite | QueueLand | QueueAutoRevert) => permit(
            writable && matches!(role, Role::System(BraidComponent::Queue, _)),
            None,
        ),
        (supported_roles!(), StackAutoRestack) => permit(
            writable
                && ref_allowed
                && member
                && matches!(role, Role::System(BraidComponent::Restack, Some(_))),
            None,
        ),
        (supported_roles!(), RepositoryGc) => permit(
            target.repository().is_some() && matches!(role, Role::System(BraidComponent::Gc, _)),
            None,
        ),
        (supported_roles!(), SettingsCommit) => permit(
            writable
                && maintainer
                && matches!(role, Role::System(BraidComponent::Settings, Some(_))),
            None,
        ),
    }
}

fn credential_allows(
    actor: &Actor,
    action: Action,
    resource: &Resource<'_>,
    permission: Permission,
) -> bool {
    use Action::*;
    let target = resource.target;
    let repo = target.repository();
    let is_repo = |id| repo.is_some_and(|repo| repo.id == id);

    match actor {
        Actor::User { .. } | Actor::Anonymous => !matches!(action, RefHold | CommentPostAskReply),
        Actor::Token { scopes, .. } => {
            action != RefHold
                && permission
                    .token_scope
                    .is_some_and(|scope| scopes.scopes.contains(&scope))
                && scopes
                    .repositories
                    .as_ref()
                    .is_none_or(|allowed| repo.is_some_and(|repo| allowed.contains(&repo.id)))
        }
        Actor::Session {
            session, grants, ..
        } => {
            let Some(access) = resource.session.filter(|access| access.session == *session) else {
                return false;
            };
            if !is_repo(grants.repo) {
                return false;
            }
            match action {
                RepositoryRead | RefFetch | LfsDownload | PullRead | IssueRead | StackRead => true,
                PullCreate => access.work,
                CommentPostAskReply => {
                    !access.work && target.detail() == Some(RepositoryTarget::AskThread(*session))
                }
                StackCreate => access.work && access.may_open_stacks,
                PullAutoMerge | QueueEnqueue => {
                    access.work
                        && matches!(target.detail(), Some(RepositoryTarget::Pull(pull))
                        if pull.authoring_session == Some(*session)
                            && pull.session_auto_merge_allowed
                            && (action != QueueEnqueue || pull.session_auto_merge_armed))
                }
                RefCreate | RefUpdate | RefDelete | RefHold => {
                    access.work
                        && grants.branch_scope.is_some()
                        && matches!(target.detail(), Some(RepositoryTarget::Ref(reference))
                        if reference.session_branch_matches
                            && match (grants.push, action) {
                                (PushRule::Ask, RefHold) => true,
                                (PushRule::Ask, _) => reference.held_push_approved,
                                (PushRule::Allow, _) => action != RefHold,
                                (PushRule::Never, _) => false,
                            })
                }
                _ => false,
            }
        }
        Actor::Reviewer { repo, session, .. } => {
            is_repo(*repo)
                && match action {
                    RepositoryRead | RefFetch | PullRead => true,
                    ReviewSubmitAgent => {
                        matches!(target.detail(), Some(RepositoryTarget::Pull(pull))
                if pull.assigned_reviewer == Some(*session) && pull.authoring_session != Some(*session))
                    }
                    _ => false,
                }
        }
        Actor::Job {
            repo,
            trust_tier,
            permissions,
            ..
        } => {
            let name = match action {
                RefFetch => "repo:read",
                ReleaseAssetUpload if *trust_tier == TrustTier::Protected => "release:asset:write",
                _ => return false,
            };
            is_repo(*repo)
                && permissions.contains(name)
                && resource.job.is_some_and(|access| {
                    access.policy_allowlist.contains(&action)
                        && access.tier_allowlist.contains(&action)
                })
        }
        Actor::DeployKey { repo, .. } => {
            is_repo(*repo) && matches!(action, RefFetch | RefCreate | RefUpdate | RefDelete)
        }
        Actor::Braid { .. } => matches!(
            action,
            QueueCandidateWrite
                | QueueLand
                | QueueAutoRevert
                | StackAutoRestack
                | RepositoryGc
                | SettingsCommit
        ),
    }
}
