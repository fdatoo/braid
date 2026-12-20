use super::{NoBody, PageFilter, Services};
use crate::request_meta::{AuthorizedRequest, Page, PageRequest};
use braid_db::{AuditAction, AuditEntry, AuditFilter, AuditResult, Db, OutboxSeq, SignInMethod};
use braid_types::{
    Actor, AgentId, BraidComponent, DeployKeyId, ErrorCode, JobId, PendingPasswordId,
    RecoveryCodeId, RequestId, SessionId, Timestamp, TokenId, UserId, WebSessionId,
};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Value, json};

pub(super) const FILTERS: &[PageFilter] = &[
    PageFilter {
        name: "result",
        description: "Match the recorded outcome.",
        schema: || json!({"type": "string", "enum": ["applied", "denied", "locked_out"]}),
    },
    PageFilter {
        name: "request_id",
        description: "Match the exact request UUID.",
        schema: || json!({"type": "string", "format": "uuid"}),
    },
    PageFilter {
        name: "from",
        description: "Inclusive operation time, in signed decimal Unix microseconds.",
        schema: micros_schema,
    },
    PageFilter {
        name: "before",
        description: "Exclusive operation time, in signed decimal Unix microseconds.",
        schema: micros_schema,
    },
];

fn micros_schema() -> Value {
    json!({"type": "string", "pattern": "^(0|-?[1-9][0-9]{0,18})$"})
}

const INVALID: ErrorCode = ErrorCode::InvalidRequest;

pub(super) async fn read(
    services: &Services<'_, impl Db>,
    request: &AuthorizedRequest<'_>,
    _instance: (),
    _body: NoBody,
) -> Result<Page<AuditEntryView>, ErrorCode> {
    let page = request.metadata.page.ok_or(INVALID)?;
    let after = page
        .cursor()
        .map(|cursor| OutboxSeq::new(decimal(cursor)?).ok_or(INVALID))
        .transpose()?;
    let items = services.db.list_filtered_audit(
        braid_db::PageRequest { after, limit: page.limit() },
        filters(page)?,
    ).await.map_err(|error| {
        tracing::error!(request_id = %request.metadata.id, %error, "could not read audit trail");
        ErrorCode::Internal
    })?;
    page.finish(
        items.items.into_iter().map(AuditEntryView::from).collect(),
        items.next.map(|seq| seq.get().to_string()),
    )
}

fn filters(page: &PageRequest<'_>) -> Result<AuditFilter, ErrorCode> {
    let instant = |name| {
        page.filter(name)
            .map(|value| decimal(value).map(Timestamp::from_unix_micros))
            .transpose()
    };
    let filter = AuditFilter {
        result: match page.filter("result") {
            None => None,
            Some("applied") => Some(AuditResult::Applied),
            Some("denied") => Some(AuditResult::Denied),
            Some("locked_out") => Some(AuditResult::LockedOut),
            Some(_) => return Err(INVALID),
        },
        request_id: page
            .filter("request_id")
            .map(|id| id.parse().map_err(|_| INVALID))
            .transpose()?,
        from: instant("from")?,
        before: instant("before")?,
    };
    if matches!((filter.from, filter.before), (Some(from), Some(before)) if from > before) {
        return Err(INVALID);
    }
    Ok(filter)
}

fn decimal(text: &str) -> Result<i64, ErrorCode> {
    let number: i64 = text.parse().map_err(|_| INVALID)?;
    if text != number.to_string() {
        return Err(INVALID);
    }
    Ok(number)
}

/// Credential-free audit record shared by the HTTP response and operator output.
#[derive(Serialize, JsonSchema)]
pub struct AuditEntryView {
    /// Exact decimal audit position.
    sequence: String,
    actor: AuditActor,
    principal: Option<UserId>,
    action: AuditOperation,
    resource: AuditResource,
    request_id: RequestId,
    result: AuditOutcome,
    /// Unix microseconds at operation time, as an exact decimal string.
    recorded_at: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum AuditActor {
    Anonymous,
    User { user: UserId },
    Token { token: TokenId },
    Session { session: SessionId, agent: AgentId },
    Reviewer { session: SessionId, agent: AgentId },
    Job { job: JobId },
    DeployKey { key: DeployKeyId },
    Braid { component: AuditComponent },
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum AuditComponent {
    Queue,
    Restack,
    Gc,
    Settings,
}

impl From<Actor> for AuditActor {
    fn from(actor: Actor) -> Self {
        match actor {
            Actor::Anonymous => Self::Anonymous,
            Actor::User { user } => Self::User { user },
            Actor::Token { token, .. } => Self::Token { token },
            Actor::Session { session, agent, .. } => Self::Session { session, agent },
            Actor::Reviewer { session, agent, .. } => Self::Reviewer { session, agent },
            Actor::Job { job, .. } => Self::Job { job },
            Actor::DeployKey { key, .. } => Self::DeployKey { key },
            Actor::Braid { component } => Self::Braid {
                component: match component {
                    BraidComponent::Queue => AuditComponent::Queue,
                    BraidComponent::Restack => AuditComponent::Restack,
                    BraidComponent::Gc => AuditComponent::Gc,
                    BraidComponent::Settings => AuditComponent::Settings,
                },
            },
        }
    }
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum AuditOutcome {
    Applied,
    Denied,
    LockedOut,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum AuditOperation {
    SetupTokenRotated,
    InstanceClaimed,
    UserCreated,
    InviteIssued,
    InviteRedeemed,
    InviteRevoked,
    UserDisabled,
    PasswordFailure,
    PasswordLockout,
    PasswordAccepted,
    PendingPasswordRevoked,
    PasswordSet,
    TotpEnrolled,
    TotpRemoved,
    RecoveryCodeRevoked,
    PasskeyRegistered,
    PasskeyRenamed,
    PasskeyCounterRegression,
    PasskeyRemoved,
    SignedIn,
    SignInDenied,
    WebSessionRevoked,
    OtherWebSessionsRevoked,
    InstanceSettingsSet,
    FeatureFlagSet,
}

#[derive(Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum AuditResource {
    Instance,
    User {
        user: UserId,
    },
    Invite {
        selector: String,
    },
    InviteRedemption {
        selector: String,
        member: UserId,
    },
    PendingPassword {
        user: UserId,
        pending: PendingPasswordId,
    },
    RecoveryCode {
        user: UserId,
        code: RecoveryCodeId,
    },
    SignIn {
        method: AuditSignInMethod,
    },
    PasswordThrottle {
        id: String,
        until: String,
    },
    WebSession {
        user: UserId,
        session: WebSessionId,
    },
    OtherWebSessions {
        user: UserId,
        current: WebSessionId,
        revoked: String,
    },
    FeatureFlag {
        name: String,
    },
    FeatureFlagOverride {
        name: String,
        enabled: bool,
        version: String,
    },
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum AuditSignInMethod {
    Password,
    Totp,
    RecoveryCode,
    Passkey,
}

impl From<AuditEntry> for AuditEntryView {
    fn from(entry: AuditEntry) -> Self {
        let principal = entry.principal();
        let (action, resource) = match entry.action {
            AuditAction::SetupTokenRotated => {
                (AuditOperation::SetupTokenRotated, AuditResource::Instance)
            }
            AuditAction::InstanceClaimed(user) => (
                AuditOperation::InstanceClaimed,
                AuditResource::User { user },
            ),
            AuditAction::UserCreated(user) => {
                (AuditOperation::UserCreated, AuditResource::User { user })
            }
            AuditAction::InviteIssued(selector) => (
                AuditOperation::InviteIssued,
                AuditResource::Invite {
                    selector: hex::encode(selector.0),
                },
            ),
            AuditAction::InviteRedeemed(selector, member) => (
                AuditOperation::InviteRedeemed,
                AuditResource::InviteRedemption {
                    selector: hex::encode(selector.0),
                    member,
                },
            ),
            AuditAction::InviteRevoked(selector) => (
                AuditOperation::InviteRevoked,
                AuditResource::Invite {
                    selector: hex::encode(selector.0),
                },
            ),
            AuditAction::UserDisabled(user) => {
                (AuditOperation::UserDisabled, AuditResource::User { user })
            }
            AuditAction::PasswordFailure => (
                AuditOperation::PasswordFailure,
                AuditResource::SignIn {
                    method: AuditSignInMethod::Password,
                },
            ),
            AuditAction::PasswordLockout(id, until) => (
                AuditOperation::PasswordLockout,
                AuditResource::PasswordThrottle {
                    id: id.position().get().to_string(),
                    until: until.as_unix_micros().to_string(),
                },
            ),
            AuditAction::PasswordAccepted(user) => (
                AuditOperation::PasswordAccepted,
                AuditResource::User { user },
            ),
            AuditAction::PendingPasswordRevoked(user, pending) => (
                AuditOperation::PendingPasswordRevoked,
                AuditResource::PendingPassword { user, pending },
            ),
            AuditAction::PasswordSet(user) => {
                (AuditOperation::PasswordSet, AuditResource::User { user })
            }
            AuditAction::TotpEnrolled(user) => {
                (AuditOperation::TotpEnrolled, AuditResource::User { user })
            }
            AuditAction::TotpRemoved(user) => {
                (AuditOperation::TotpRemoved, AuditResource::User { user })
            }
            AuditAction::RecoveryCodeRevoked(user, code) => (
                AuditOperation::RecoveryCodeRevoked,
                AuditResource::RecoveryCode { user, code },
            ),
            AuditAction::PasskeyRegistered(user) => (
                AuditOperation::PasskeyRegistered,
                AuditResource::User { user },
            ),
            AuditAction::PasskeyRenamed(user) => {
                (AuditOperation::PasskeyRenamed, AuditResource::User { user })
            }
            AuditAction::PasskeyCounterRegression => (
                AuditOperation::PasskeyCounterRegression,
                AuditResource::SignIn {
                    method: AuditSignInMethod::Passkey,
                },
            ),
            AuditAction::PasskeyRemoved(user) => {
                (AuditOperation::PasskeyRemoved, AuditResource::User { user })
            }
            AuditAction::SignedIn(user, session) => (
                AuditOperation::SignedIn,
                AuditResource::WebSession { user, session },
            ),
            AuditAction::SignInDenied(method) => (
                AuditOperation::SignInDenied,
                AuditResource::SignIn {
                    method: match method {
                        SignInMethod::Password => AuditSignInMethod::Password,
                        SignInMethod::Totp => AuditSignInMethod::Totp,
                        SignInMethod::RecoveryCode => AuditSignInMethod::RecoveryCode,
                        SignInMethod::Passkey => AuditSignInMethod::Passkey,
                    },
                },
            ),
            AuditAction::WebSessionRevoked(user, session) => (
                AuditOperation::WebSessionRevoked,
                AuditResource::WebSession { user, session },
            ),
            AuditAction::OtherWebSessionsRevoked(user, current, revoked) => (
                AuditOperation::OtherWebSessionsRevoked,
                AuditResource::OtherWebSessions {
                    user,
                    current,
                    revoked: revoked.to_string(),
                },
            ),
            AuditAction::InstanceSettingsSet => {
                (AuditOperation::InstanceSettingsSet, AuditResource::Instance)
            }
            AuditAction::FeatureFlagSet(name) => (
                AuditOperation::FeatureFlagSet,
                AuditResource::FeatureFlag { name },
            ),
            AuditAction::FeatureFlagChanged {
                name,
                enabled,
                version,
            } => (
                AuditOperation::FeatureFlagSet,
                AuditResource::FeatureFlagOverride {
                    name,
                    enabled,
                    version: version.to_string(),
                },
            ),
        };
        Self {
            sequence: entry.seq.get().to_string(),
            actor: entry.actor.into(),
            principal,
            action,
            resource,
            request_id: entry.request.id,
            result: match entry.result {
                AuditResult::Applied => AuditOutcome::Applied,
                AuditResult::Denied => AuditOutcome::Denied,
                AuditResult::LockedOut => AuditOutcome::LockedOut,
            },
            recorded_at: entry.recorded_at.as_unix_micros().to_string(),
        }
    }
}

#[cfg(test)]
pub(super) fn replay(actor: &Actor) -> super::Replay<'_> {
    let mut fixture = super::health_fixture(actor);
    let principal = actor.principal_user().map(|user| super::Principal {
        user,
        instance_admin: true,
    });
    fixture.request.context.principal = principal;
    fixture.resource.principal = principal;
    fixture
}
