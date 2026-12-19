use crate::{AgentId, DeployKeyId, JobId, RepoId, SessionId, TokenId, UserId};
use std::collections::BTreeSet;

/// The authenticated identity and any restrictions carried with a request or effect.
///
/// This is internal data, not an API request body or an authorization verdict.
/// The authentication edge constructs it and authz evaluates it against live state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Actor {
    /// An authenticated person.
    User {
        /// The account.
        user: UserId,
    },
    /// A scoped personal access token.
    Token {
        /// The account the token acts for.
        user: UserId,
        /// The token record, not the credential bytes.
        token: TokenId,
        /// The token's limits, before checking live permissions.
        scopes: TokenScopes,
    },
    /// A working or ask session acting for a person.
    Session {
        /// The session record.
        session: SessionId,
        /// The agent running the session.
        agent: AgentId,
        /// The person the session acts for.
        principal: UserId,
        /// Repository and push restrictions.
        grants: SessionGrants,
    },
    /// A review session started by Braid for a repository.
    Reviewer {
        /// The session record.
        session: SessionId,
        /// The reviewer agent.
        agent: AgentId,
        /// The repository that started the review.
        repo: RepoId,
    },
    /// A job using its lease credential.
    Job {
        /// The job record.
        job: JobId,
        /// The tier computed for the commits this job builds.
        trust_tier: TrustTier,
        /// The job's repository.
        repo: RepoId,
        /// Declared permission names to intersect with policy and tier. Names
        /// carry no authority on their own; authz must recognize and check them.
        permissions: BTreeSet<String>,
    },
    /// A repository-scoped deploy key.
    DeployKey {
        /// The deploy key record, not the key material.
        key: DeployKeyId,
        /// The only repository the key can access.
        repo: RepoId,
        /// Whether the key can request writes.
        write: bool,
    },
    /// One of Braid's own components acting without a user credential.
    Braid {
        /// The component initiating the operation.
        component: BraidComponent,
    },
    /// No authenticated identity.
    Anonymous,
}

impl Actor {
    /// Returns the user represented by this actor, if any.
    ///
    /// `None` means there is no user represented, not that the actor has
    /// unrestricted access. Authorization must inspect the actor variant.
    pub fn principal_user(&self) -> Option<UserId> {
        match *self {
            Self::User { user } | Self::Token { user, .. } => Some(user),
            Self::Session { principal, .. } => Some(principal),
            Self::Reviewer { .. }
            | Self::Job { .. }
            | Self::DeployKey { .. }
            | Self::Braid { .. }
            | Self::Anonymous => None,
        }
    }
}

/// Braid components with their own system identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BraidComponent {
    /// The merge queue.
    Queue,
    /// The stack restacker.
    Restack,
    /// The garbage collector.
    Gc,
    /// Instance or repository settings.
    Settings,
}

/// A capability a personal access token can request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TokenScope {
    /// `repo:read`.
    RepoRead,
    /// `repo:write`.
    RepoWrite,
    /// `queue`.
    Queue,
    /// `sessions:start`.
    SessionsStart,
    /// `sessions:attach`.
    SessionsAttach,
    /// `inbox:read`.
    InboxRead,
    /// `checks:write`.
    ChecksWrite,
    /// `admin`.
    Admin,
}

/// Restrictions recorded for a personal access token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenScopes {
    /// The scopes explicitly assigned to the token.
    pub scopes: BTreeSet<TokenScope>,
    /// An optional repository allowlist. `Some(empty)` allows no repositories.
    /// `None` adds no repository restriction beyond live account permissions.
    pub repositories: Option<BTreeSet<RepoId>>,
}

/// Restrictions recorded for an agent session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionGrants {
    /// The repository the session can act on.
    pub repo: RepoId,
    /// The branch pattern granted by policy, or `None` for no push scope.
    pub branch_scope: Option<String>,
    /// How pushes inside the branch scope are handled.
    pub push: PushRule,
}

/// How a session may push within its branch scope, subject to live checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushRule {
    /// Allow pushes that pass the other checks.
    Allow,
    /// Hold the push for explicit approval.
    Ask,
    /// Refuse all pushes.
    Never,
}

/// Trust tier derived from the commits under test.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrustTier {
    /// Commits on a protected branch.
    Protected,
    /// A queue candidate.
    Candidate,
    /// A member change, including exact-head approvals.
    Member,
    /// An unapproved agent, session, or fork change.
    Untrusted,
}
