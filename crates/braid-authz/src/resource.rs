//! Live facts provided by the resource loader. None of these are request data.

use crate::Action;
use braid_types::{JobId, OrgId, RepoId, SessionId, TrustTier, UserId};

/// Live account authority. Load only enabled accounts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Principal {
    /// Account represented by the credential or job trigger.
    pub user: UserId,
    /// Authority over instance administration, not over repository contents.
    pub instance_admin: bool,
}

/// Effective repository membership, independent of instance administration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepositoryRole {
    /// Read and, when enabled, comment.
    Reader,
    /// Contribute changes and reviews.
    Member,
    /// Manage the repository.
    Maintainer,
}

/// Current repository access facts for this request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Repository {
    /// Owning repository, even for a nested resource.
    pub id: RepoId,
    /// Highest live role for the named user, including ownership if applicable.
    pub membership: Option<(UserId, RepositoryRole)>,
    /// Repository allows all enabled, signed-in users to read.
    pub signed_in_read: bool,
    /// Repository visibility is public rather than private.
    pub public: bool,
    /// The instance enables anonymous access to public repositories.
    pub anonymous_access: bool,
    /// Readers may post comments.
    pub reader_comments: bool,
    /// The repository is read-only until unarchived.
    pub archived: bool,
}

/// Membership in a minimal organization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrganizationRole {
    /// An organization member.
    Member,
    /// An organization owner.
    Owner,
}

/// Live membership in the organization being accessed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Organization {
    /// Owning organization.
    pub id: OrgId,
    /// Membership of the named user.
    pub membership: Option<(UserId, OrganizationRole)>,
}

/// Namespace of a repository being created, imported, forked or transferred.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    /// A personal namespace.
    User(UserId),
    /// An organization's namespace.
    Organization(Organization),
}

/// Gate for first-run setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setup {
    /// An account exists or the setup token was not accepted.
    Unavailable,
    /// No account exists and the one-time setup token was verified.
    FreshWithToken,
}

/// The sign-in step established by the edge. Success here only authorizes
/// attempting the step, not issuing a credential or completing sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignIn {
    /// No sign-in step is available.
    Unavailable,
    /// Password sign-in is available on the initialized instance.
    Password,
    /// A live first-factor challenge requires a second factor.
    SecondFactor,
    /// Passkey sign-in is available on the initialized instance.
    Passkey,
    /// The configured OIDC flow is available and any callback state was verified.
    Oidc,
    /// The invite is verified, unused and live.
    Invite,
    /// Device login grants may be requested.
    DeviceRequest,
    /// The device polling secret names a live grant.
    DevicePoll,
    /// The live device challenge is pending approval by this account.
    DeviceApproval(UserId),
}

/// The authorization target, loaded through its owning resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// Instance-level operation.
    Instance,
    /// A first-run setup step.
    Setup(Setup),
    /// A sign-in or device grant step.
    SignIn(SignIn),
    /// An account or personal settings owned by it.
    Account(UserId),
    /// An organization.
    Organization(Organization),
    /// A repository creation or import destination.
    Namespace(Owner),
    /// A repository or a child loaded through it.
    Repository(Repository, RepositoryTarget),
}

/// Context needed by operations on a repository or one of its children.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepositoryTarget {
    /// The repository itself, or a child with no extra authorization gate.
    Repository,
    /// A specific ref, checked against policy for this actor and operation.
    Ref(RefAccess),
    /// An existing pull request.
    Pull(PullAccess),
    /// A queue entry, with the enqueueing principal and live jump rule.
    QueueEntry {
        /// The principal of the actor that enqueued it, when there is one.
        author: Option<UserId>,
        /// Live jump policy allows this actor to jump this entry.
        jump_allowed: bool,
    },
    /// The destination for a fork or transfer from this repository.
    Destination(Owner),
    /// A child owned by the named user, such as a comment or LFS lock.
    Owned(UserId),
    /// The thread that started this ask session, for posting its reply.
    AskThread(SessionId),
    /// A release or an asset loaded through its release.
    Release {
        /// Drafts and their assets are visible only to members.
        draft: bool,
    },
    /// Starting an agent session on this target is allowed by live policy.
    SessionStart,
    /// A session and the principal it works for.
    Session(UserId),
}

/// Facts from the branch policy and push-approval checks for one exact ref operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefAccess {
    /// The current branch rule permits this operation for the actor. Reserved
    /// namespaces must be excluded from ordinary writes by this check.
    pub rule_allows: bool,
    /// The actual branch matches the current session's granted branch pattern.
    pub session_branch_matches: bool,
    /// A live approval matches this session, ref, expected old tip and new OID.
    pub held_push_approved: bool,
}

/// Pull-specific restrictions loaded for the current revision and policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PullAccess {
    /// The principal of the author, when there is one.
    pub author: Option<UserId>,
    /// The session that authored the pull, if the author was a session.
    pub authoring_session: Option<SessionId>,
    /// An independent review session assigned to this revision.
    pub assigned_reviewer: Option<SessionId>,
    /// Repository policy currently allows the authoring session to set auto-merge.
    pub session_auto_merge_allowed: bool,
    /// Auto-merge is armed by the authoring session itself.
    pub session_auto_merge_armed: bool,
}

/// Restrictions from the live record of an authenticated agent session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionAccess {
    /// The credential's session. Omit the record if the session has ended.
    pub session: SessionId,
    /// The session is in work mode, rather than read-only ask mode.
    pub work: bool,
    /// The live repository policy allows this working session to open stacks.
    pub may_open_stacks: bool,
}

/// Live limits for a job credential, scoped to the target repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobAccess<'a> {
    /// The live job, if its lease is still valid.
    pub job: JobId,
    /// The job's live triggering principal. Do not load this from token claims.
    pub principal: Principal,
    /// Trust tier of that live job, not supplied by the caller.
    pub trust_tier: TrustTier,
    /// Policy allowlist of actions for this job and the target repository.
    pub policy_allowlist: &'a [Action],
    /// Actions allowed in this tier for the trigger and definition source.
    pub tier_allowlist: &'a [Action],
}

/// Current authorization inputs from the trusted edge. Load again when
/// rechecking a deferred effect or committing at a mutable boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resource<'a> {
    /// Parent-scoped target for this operation.
    pub target: Target,
    /// The enabled principal for this actor or delegated system effect.
    /// Job callers instead load the triggering principal through the lease.
    pub principal: Option<Principal>,
    /// Live session state, required for a working or ask session credential.
    pub session: Option<SessionAccess>,
    /// Live lease and policy, required for a job credential.
    pub job: Option<JobAccess<'a>>,
}

impl Resource<'_> {
    /// A target with no verified principal, session or job context.
    pub const fn new(target: Target) -> Self {
        Self {
            target,
            principal: None,
            session: None,
            job: None,
        }
    }
}

impl Target {
    pub(crate) fn repository(self) -> Option<Repository> {
        match self {
            Self::Repository(repo, _) => Some(repo),
            _ => None,
        }
    }

    pub(crate) fn detail(self) -> Option<RepositoryTarget> {
        match self {
            Self::Repository(_, detail) => Some(detail),
            _ => None,
        }
    }
}
