/// A named operation in the 1.0 authorization surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Action {
    /// Check liveness or readiness (§16 Observability).
    HealthRead,
    /// Read the token-gated setup flow (§16 First-run setup).
    SetupRead,
    /// Complete the first-admin and instance URL setup (§16 First-run setup).
    SetupComplete,
    /// Begin password sign-in (§6 Sign-in).
    LoginPassword,
    /// Complete an in-progress TOTP or recovery-code challenge (§6 Sign-in).
    LoginSecondFactor,
    /// Run the passkey sign-in flow (§6 Sign-in).
    LoginPasskey,
    /// Run the configured OIDC sign-in flow (§6 Sign-in).
    LoginOidc,
    /// Accept a verified invite (§6 Sign-in).
    InviteAccept,
    /// Request a device login challenge (§6 Sign-in).
    DeviceRequest,
    /// Poll a device login challenge using its secret (§6 Sign-in).
    DevicePoll,
    /// Approve a pending device login for oneself (§17 Approve CLI or agent).
    DeviceApprove,
    /// Read one's own account settings (§17 Account settings).
    AccountRead,
    /// Update one's own profile (§17 Account settings).
    ProfileWrite,
    /// Change one's password (§6 Sign-in).
    PasswordChange,
    /// Configure TOTP or regenerate recovery codes (§17 Account settings).
    SecondFactorWrite,
    /// Register, update or remove one's passkeys (§17 Account settings).
    PasskeyWrite,
    /// Revoke one of one's web sessions (§6 Sign-in).
    WebSessionRevoke,
    /// End the current web session (§6 Sign-in).
    SignOut,
    /// Create or revoke one's personal access tokens (§17 New token).
    TokenWrite,
    /// Register, update or revoke one's SSH keys (§6 Credentials).
    SshKeyWrite,
    /// Change one's channel preferences (§12 Notifications and inbox).
    NotificationPreferencesWrite,
    /// Manage one's connected apps or agents (§17 Account settings).
    ConnectedAppWrite,
    /// Read one's inbox (§12 Notifications and inbox).
    InboxRead,
    /// Mark one's notifications done, unread or snoozed (§17 Inbox).
    InboxUpdate,
    /// Open an event stream; authorize each topic at delivery (§12 Live events).
    EventsRead,
    /// Start a search; authorize each result individually (§12 Search).
    Search,
    /// Create an organization (§6 People, owners and roles).
    OrgCreate,
    /// Read an organization's member settings (§6 People, owners and roles).
    OrgRead,
    /// Manage an organization's settings and members (§6 People, owners and roles).
    OrgWrite,
    /// Manage instance user accounts (§6 People, owners and roles).
    UserManage,
    /// Issue a signup invite (§6 Sign-in).
    InviteIssue,
    /// Read instance settings or operator status (§16 Observability).
    InstanceSettingsRead,
    /// Save instance settings (§6 People, owners and roles).
    InstanceSettingsWrite,
    /// Manage runners and registration credentials (§16 Runners).
    RunnerManage,
    /// Configure hosted agent API keys (§6 People, owners and roles).
    AgentKeyWrite,
    /// Read the instance audit trail (§12 Audit).
    AuditRead,
    /// Exchange a registration token for a runner credential (§16 Runners).
    RunnerRegister,
    /// Acquire or renew a runner lease (§9 Runner protocol).
    RunnerLease,
    /// Stream runner commands, logs, results or artifacts (§9 Runner protocol).
    RunnerReport,
    /// Create a repository under a user or organization (§17 New repository).
    RepositoryCreate,
    /// Import a GitHub repository under a user or organization (§12 Import and forks).
    RepositoryImport,
    /// Fork a readable source into an authorized destination (§12 Import and forks).
    RepositoryFork,
    /// Read repository metadata, code, history, blame, or raw files (§17 Code, File and Commits).
    RepositoryRead,
    /// Star or unstar a repository (§17 Code).
    RepositoryStar,
    /// Read repository settings and preview policy edits (§13 Preferences and accessibility).
    RepositorySettingsRead,
    /// Save policy through the config lane (§7 Policy: settings as files).
    RepositorySettingsWrite,
    /// Change the repository access list or baseline (§17 Repository settings).
    RepositoryAccessWrite,
    /// Configure repository deploy keys (§6 Credentials).
    DeployKeyWrite,
    /// Set or clear a repository or environment secret (§9 Environments and secrets).
    SecretWrite,
    /// Inspect webhook configuration or delivery details (§12 Webhooks).
    WebhookRead,
    /// Configure and control webhook delivery (§12 Webhooks).
    WebhookWrite,
    /// Make a repository read-only (§16 Deleting, archiving and transferring).
    RepositoryArchive,
    /// Restore write access to an archived repository (§17 Repository settings).
    RepositoryUnarchive,
    /// Transfer a repository to a different owner (§16 Deleting, archiving and transferring).
    RepositoryTransfer,
    /// Delete a repository (§17 Delete repository).
    RepositoryDelete,
    /// Advertise visible refs or download objects reachable through them (§4 Fetch).
    RefFetch,
    /// Create a branch or tag (§17 Branches).
    RefCreate,
    /// Update an existing ref (§4 Push).
    RefUpdate,
    /// Delete a branch or tag (§17 Branches).
    RefDelete,
    /// Prepare a held session push, without committing the ref (§10 Push approval).
    RefHold,
    /// Build a web commit on a writable branch (§4 Web commits).
    WebCommit,
    /// Download an LFS object through its owning repository (§4 LFS).
    LfsDownload,
    /// Upload an LFS object to its owning repository (§4 LFS).
    LfsUpload,
    /// Acquire a repository-scoped LFS lock (§4 LFS).
    LfsLock,
    /// Release a repository-scoped LFS lock (§4 LFS).
    LfsUnlock,
    /// Read pull requests, their diff, reviews and discussions (§17 Pull request).
    PullRead,
    /// Open a pull request (§17 New pull request).
    PullCreate,
    /// Change pull request properties, state or base (§7 Pull request model).
    PullEdit,
    /// Enable or disable a pull request's auto-merge (§7 Mergeability and the merge box).
    PullAutoMerge,
    /// Change one's viewed marks on the diff (§7 Review).
    PullViewed,
    /// Ask a reviewer to review a pull request (§7 Review).
    PullRequestReview,
    /// Post a non-verdict comment to an issue or a pull request (§7 Review, §11 Comments).
    CommentCreate,
    /// Post the result of a thread-scoped ask session to that thread (§7 Review).
    CommentPostAskReply,
    /// Edit or delete an existing comment (§7 Review, §11 Comments).
    CommentManage,
    /// Resolve or reopen a review thread (§7 Review).
    ThreadResolve,
    /// Save pending review comments (§7 Review).
    ReviewDraftWrite,
    /// Approve a pull request as a person (§7 Landing rules and evidence).
    PullApprove,
    /// Submit a request for changes as a person (§7 Review).
    PullRequestChanges,
    /// Dismiss an existing review (§6 People, owners and roles).
    ReviewDismiss,
    /// Submit a verdict from the assigned Braid review session (§7 Review sessions).
    ReviewSubmitAgent,
    /// Commit a suggestion to the pull request's head (§7 Review).
    PullApplySuggestion,
    /// Commit conflict resolutions to the head (§7 Conflict resolution in the browser).
    PullResolveConflicts,
    /// Update the pull request's writable head onto its base (§7 Mergeability and the merge box).
    PullUpdateBranch,
    /// Mark a landed change as read (§7 Review after landing).
    PullMarkRead,
    /// Open a revert pull request for a landed change (§7 Review after landing).
    PullRevert,
    /// Read queue lanes, entries, batches or statistics (§17 Merge queue).
    QueueRead,
    /// Add an eligible change to its lane (§7 Mergeability and the merge box).
    QueueEnqueue,
    /// Remove a queue entry (§8 Controls).
    QueueRemove,
    /// Jump a queue entry to the front (§8 Controls).
    QueueJump,
    /// Pause a queue lane (§8 Controls).
    QueuePause,
    /// Resume merges on a paused lane (§8 Controls).
    QueueResume,
    /// Change a lane's dry-run setting (§8 Controls).
    QueueDryRun,
    /// Retry a held or failed batch (§17 Batch drawer).
    QueueRetry,
    /// Eject an entry or batch (§17 Batch drawer).
    QueueEject,
    /// Fast-forward outside the queue as an instance admin with live repository
    /// maintainer access (§8 Controls).
    EmergencyMerge,
    /// Read runs and job state (§17 Pipelines).
    PipelineRead,
    /// Trigger a manual pipeline run (§9 Pipeline definition).
    PipelineRun,
    /// Rerun failed jobs (§17 Pipeline run).
    PipelineRetry,
    /// Cancel a pipeline run (§9 Scheduler and leases).
    PipelineCancel,
    /// Approve a run of the exact head of an untrusted change (§9 Trust tiers).
    RunApprove,
    /// Release a run's environment (§9 Environments and secrets).
    EnvironmentRelease,
    /// Report an external check for a commit (§9 Pipeline definition).
    CheckWrite,
    /// Read job logs (§9 Logs, artifacts and caches).
    LogRead,
    /// Download a published job artifact (§9 Logs, artifacts and caches).
    ArtifactRead,
    /// Read sessions and their event streams (§17 Sessions).
    SessionRead,
    /// Start a work or ask session (§10 Lifecycle).
    SessionStart,
    /// Attach an agent to a session (§10 One protocol: ACP).
    SessionAttach,
    /// Reply to a session (§17 Session, live).
    SessionReply,
    /// Interrupt a session's current turn (§10 Lifecycle).
    SessionInterrupt,
    /// Stop a session (§17 Stop confirm).
    SessionStop,
    /// Resume an ended session (§10 Lifecycle).
    SessionResume,
    /// Approve an exact held push or add a branch grant (§10 Push approval).
    SessionPushApprove,
    /// Reject a held push (§10 Push approval).
    SessionPushDeny,
    /// Read a stack and its layer state (§17 Stacked pull request).
    StackRead,
    /// Create a stack (§7 Stacks).
    StackCreate,
    /// Change a stack's shape (§17 Stack actions).
    StackEdit,
    /// Restack explicitly or resolve a restack conflict (§7 Stacks).
    StackRestack,
    /// Set auto-merge for layers of a stack (§7 Stacks).
    StackAutoMerge,
    /// Read issues, lists and activity (§11 Issues and planning).
    IssueRead,
    /// Create an issue (§17 New issue).
    IssueCreate,
    /// Edit issues, properties and relations, including in bulk (§11 Issues and planning).
    IssueEdit,
    /// Manage repository issue labels or cycles (§11 Issues and planning).
    IssueMetadataWrite,
    /// Upload or remove an issue attachment (§11 Comments and activity).
    IssueAttachmentWrite,
    /// Save a personal list or board view (§11 Lists and views).
    SavedViewWrite,
    /// Read a published or draft release (§12 Releases).
    ReleaseRead,
    /// Create, edit or delete release notes and drafts (§17 Releases).
    ReleaseWrite,
    /// Publish a release draft (§12 Releases).
    ReleasePublish,
    /// Download an asset through its parent release (§12 Releases).
    ReleaseAssetRead,
    /// Upload an asset to its release (§12 Releases).
    ReleaseAssetUpload,
    /// Write an immutable queue candidate ref (§8 Entries, batches and candidates).
    QueueCandidateWrite,
    /// Land a tested candidate (§8 The merge step).
    QueueLand,
    /// Open and queue an inverse of an unread landed change (§7 Review after landing).
    QueueAutoRevert,
    /// Automatically restack on behalf of the stack's author (§7 Stacks).
    StackAutoRestack,
    /// Perform leased repository storage maintenance (§4 Maintenance and garbage collection).
    RepositoryGc,
    // Keep the last variant in sync with the inventory check in tests/matrix.rs.
    /// Commit a validated settings-only change from the config lane (§7 Policy).
    SettingsCommit,
}
