//! Seeded requests through the production credential verifier and route dispatcher.

mod fixtures;

use crate::{Action, Check, Failure, Fault, Process, Report, Scenario, Seed, Violation, run};
use braid_api::{
    CsrfProof, LoadContext, Method, PageRequest, ROUTES, Request, RequestMetadata, Services,
    credentials::authenticate_web_session,
};
use braid_authz::Principal;
use braid_db::{InstanceRole, PageLimit, User};
use braid_rt::{Clock, Rng, Runtime};
use braid_types::{Actor, ErrorCode, RequestId, WebSessionId};
use fixtures::Credentials;
use std::sync::{Arc, Mutex};

/// A client fixture identity, not a trusted request principal.
#[derive(Clone, Copy, Debug)]
pub enum Account {
    /// The instance's first administrator.
    Admin,
    /// A separately provisioned member.
    Member,
}

/// A health request and the credential material the client presents.
#[derive(Clone, Copy, Debug)]
pub enum Health {
    /// A request without credentials.
    Public,
    /// A request with the account's own cookie.
    OwnCookie(Account),
    /// Give the account's bearer to the other session's selector.
    MixedCookie(Account),
    /// A valid cookie with a body that exceeds the route's cap.
    WithBody(Account),
}

/// Operations in the registered shell workload.
#[derive(Clone, Copy, Debug)]
pub enum Operation {
    /// Provision and verify the two test sessions.
    Provision,
    /// Send a request to `GET /healthz`.
    Health(Health),
    /// List the account's sessions with the account's own verified cookie.
    AccountSessions(Account),
}

/// Replay the production health route and live session verifier from a seed.
/// Before and after restart, probe both valid cookies, both mismatched pairs,
/// an anonymous request and a request outside the health route's body cap.
/// Each phase also lists the account sessions for both users with their own
/// verified cookies.
pub fn replay(seed: u64) -> Result<Report, Failure<Operation>> {
    use Account::{Admin, Member};
    use Action::{Operation as Submit, Poll};
    use Health::{MixedCookie, OwnCookie, Public, WithBody};

    let mut choices = Seed::new(seed);
    let mut stream = vec![Submit(Operation::Provision), Poll];
    for phase in 0..2 {
        if phase > 0 {
            stream.extend([Action::Fault(Fault::Restart), Poll]);
        }
        let oversized = if choices.next_u64() & 1 == 0 {
            Admin
        } else {
            Member
        };
        let mut clients = [
            OwnCookie(Admin),
            OwnCookie(Member),
            MixedCookie(Admin),
            MixedCookie(Member),
            Public,
            WithBody(oversized),
        ];
        for i in (1..clients.len()).rev() {
            let other = (choices.next_u64() % (i as u64 + 1)) as usize;
            clients.swap(i, other);
        }
        stream.extend(clients.map(|request| Submit(Operation::Health(request))));
        stream.extend(clients.map(|_| Poll));
        let mut accounts = [Admin, Member];
        for i in (1..accounts.len()).rev() {
            let other = (choices.next_u64() % (i as u64 + 1)) as usize;
            accounts.swap(i, other);
        }
        stream.extend(accounts.map(|account| Submit(Operation::AccountSessions(account))));
        stream.extend(accounts.map(|_| Poll));
    }
    run(seed, &stream, Shell::default)
}

#[derive(Default)]
struct Shell {
    submitted: usize,
    state: Arc<Mutex<ClientState>>,
}

#[derive(Default)]
struct ClientState {
    credentials: Option<Arc<Credentials>>,
    finished: usize,
    failure: Option<Violation>,
}

impl Scenario for Shell {
    type Operation = Operation;

    fn submit(&mut self, process: &Process, operation: &Operation) -> Check {
        self.submitted += 1;
        let state = Arc::clone(&self.state);
        let process = process.clone();
        let operation = *operation;
        process.runtime.clone().spawn_detached(async move {
            let result = execute(&process, &state, operation).await;
            let mut state = state.lock().unwrap();
            state.finished += 1;
            if let Err(failure) = result {
                state.failure.get_or_insert(failure);
            }
        });
        Ok(())
    }

    fn safety(&mut self, _: &Process) -> Check {
        self.state
            .lock()
            .unwrap()
            .failure
            .clone()
            .map_or(Ok(()), Err)
    }

    fn quiescent(&mut self, _: &Process) -> Check {
        if self.state.lock().unwrap().finished != self.submitted {
            return Err(Violation::new(
                "shell-replies",
                "not all submitted operations finished",
            ));
        }
        Ok(())
    }
}

async fn execute(process: &Process, state: &Mutex<ClientState>, op: Operation) -> Check {
    match op {
        Operation::Provision => {
            let credentials = fixtures::provision(process).await?;
            state.lock().unwrap().credentials = Some(Arc::new(credentials));
            Ok(())
        }
        Operation::Health(probe) => {
            let credentials =
                state.lock().unwrap().credentials.clone().ok_or_else(|| {
                    Violation::new("shell-fixture", "missing provisioned cookies")
                })?;
            health(process, &credentials, probe).await
        }
        Operation::AccountSessions(account) => {
            let credentials =
                state.lock().unwrap().credentials.clone().ok_or_else(|| {
                    Violation::new("shell-fixture", "missing provisioned cookies")
                })?;
            account_sessions(process, &credentials, account).await
        }
    }
}

async fn health(process: &Process, credentials: &Credentials, probe: Health) -> Check {
    let failure = |name| Violation::new(name, format!("{probe:?}"));
    let expected_viewer = match probe {
        Health::Public => None,
        Health::OwnCookie(account) | Health::WithBody(account) | Health::MixedCookie(account) => {
            Some(account)
        }
    };
    let user = if let Some(account) = expected_viewer {
        let mixed = matches!(probe, Health::MixedCookie(_));
        let selector = credentials
            .cookie(if mixed { account.other() } else { account })
            .id;
        let cookie = credentials.cookie(account);
        let verified = authenticate_web_session(&process.db, selector, cookie.secret.bearer())
            .await
            .map_err(|_| failure("shell-credential-read"))?;
        if let Some(user) = &verified {
            observe_identity(process, account, user);
        }
        match verified {
            // A rejected, explicitly supplied credential cannot become anonymous.
            None if mixed => return Ok(()),
            Some(user) if !mixed && account.matches(&user) => Some(user),
            _ => return Err(failure("shell-credential-result")),
        }
    } else {
        None
    };

    let (actor, principal) = user.map_or((Actor::Anonymous, None), |user| {
        (
            Actor::User { user: user.id },
            Some(Principal {
                user: user.id,
                instance_admin: user.role == InstanceRole::Admin,
            }),
        )
    });
    let route = ROUTES
        .iter()
        .find(|route| {
            let spec = route.spec();
            spec.method == Method::Get && spec.path == "/healthz"
        })
        .ok_or_else(|| failure("shell-health-registration"))?;
    let oversized = matches!(probe, Health::WithBody(_));
    let id = request_id(process)?;
    let result = route
        .dispatch(
            &Services::new(&process.db),
            Request {
                context: LoadContext {
                    actor: &actor,
                    principal,
                    params: &[],
                },
                body: if oversized { b"x" } else { b"" },
                csrf: CsrfProof::MissingOrInvalid,
                metadata: RequestMetadata {
                    id,
                    peer_ip: std::net::Ipv4Addr::LOCALHOST.into(),
                    device_description: None,
                    web_session: None,
                    idempotency_key: None,
                    if_match: None,
                    page: None,
                },
            },
        )
        .await;

    if let Ok(response) = &result {
        process.observe_response(expected_viewer.map(Account::id), response.json());
    }
    match result {
        Ok(response) if !oversized && response.json() == br#"{"ok":true}"# => Ok(()),
        Err(ErrorCode::PayloadTooLarge) if oversized => Ok(()),
        _ => Err(failure("shell-health-response")),
    }
}

fn request_id(process: &Process) -> Result<RequestId, Violation> {
    let mut entropy = [0; 10];
    process
        .runtime
        .fill_bytes(&mut entropy)
        .map_err(|_| Violation::new("shell-entropy", "simulated runtime entropy failed"))?;
    RequestId::from_timestamp(process.runtime.now(), entropy)
        .map_err(|_| Violation::new("shell-request-id", "invalid simulated request id"))
}

async fn account_sessions(process: &Process, credentials: &Credentials, account: Account) -> Check {
    let failure = || Violation::new("shell-account-sessions", format!("{account:?}"));
    let cookie = credentials.cookie(account);
    let user = authenticate_web_session(&process.db, cookie.id, cookie.secret.bearer())
        .await
        .map_err(|_| failure())?
        .filter(|user| account.matches(user))
        .ok_or_else(failure)?;
    observe_identity(process, account, &user);
    let actor = Actor::User { user: user.id };
    let principal = Some(Principal {
        user: user.id,
        instance_admin: user.role == InstanceRole::Admin,
    });
    let route = ROUTES
        .iter()
        .find(|route| {
            let spec = route.spec();
            spec.method == Method::Get && spec.path == "/api/v1/account/sessions"
        })
        .ok_or_else(failure)?;
    let page = PageRequest::new(PageLimit::new(50).unwrap(), None).map_err(|_| failure())?;
    let id = request_id(process)?;
    let result = route
        .dispatch(
            &Services::new(&process.db),
            Request {
                context: LoadContext {
                    actor: &actor,
                    principal,
                    params: &[],
                },
                body: b"",
                csrf: CsrfProof::MissingOrInvalid,
                metadata: RequestMetadata {
                    id,
                    peer_ip: std::net::Ipv4Addr::LOCALHOST.into(),
                    device_description: None,
                    web_session: Some(cookie.id),
                    idempotency_key: None,
                    if_match: None,
                    page: Some(&page),
                },
            },
        )
        .await;
    let response = result.map_err(|_| failure())?;
    process.observe_response(Some(account.id()), response.json());
    for secret in [
        credentials.cookie(Account::Admin).secret.bearer(),
        credentials.cookie(Account::Member).secret.bearer(),
    ] {
        if response
            .json()
            .windows(secret.len())
            .any(|window| window == secret.as_bytes())
        {
            return Err(failure());
        }
    }
    check_sessions_response(
        account,
        cookie.id,
        credentials.cookie(account.other()).id,
        response.json(),
    )
}

/// Decode a `GET /api/v1/account/sessions` page and require exactly the
/// requester's own session, marked current, with no foreign session in the
/// body. The expected IDs come from the client fixture, not from the route
/// handler or a second database read.
fn check_sessions_response(
    account: Account,
    own: WebSessionId,
    foreign: WebSessionId,
    body: &[u8],
) -> Check {
    let failure = || Violation::new("shell-account-sessions", format!("{account:?}"));
    let foreign = foreign.to_string();
    if !foreign.is_empty()
        && body
            .windows(foreign.len())
            .any(|window| window == foreign.as_bytes())
    {
        return Err(failure());
    }
    let value: serde_json::Value = serde_json::from_slice(body).map_err(|_| failure())?;
    let Some(page) = value.as_object() else {
        return Err(failure());
    };
    if page.len() != 2
        || !page.contains_key("items")
        || page.get("next_cursor") != Some(&serde_json::Value::Null)
    {
        return Err(failure());
    }
    let Some(items) = page.get("items").and_then(serde_json::Value::as_array) else {
        return Err(failure());
    };
    if items.len() != 1 {
        return Err(failure());
    }
    let Some(item) = items.first().and_then(serde_json::Value::as_object) else {
        return Err(failure());
    };
    if item.len() != 6
        || item.get("id") != Some(&serde_json::Value::String(own.to_string()))
        || item.get("current") != Some(&serde_json::Value::Bool(true))
    {
        return Err(failure());
    }
    let (Some(created), Some(expires), Some(last_used)) = (
        item.get("created_at").and_then(serde_json::Value::as_i64),
        item.get("expires_at").and_then(serde_json::Value::as_i64),
        item.get("last_used_at").and_then(serde_json::Value::as_i64),
    ) else {
        return Err(failure());
    };
    if expires <= created || last_used < created {
        return Err(failure());
    }
    let Some(client) = item.get("client").and_then(serde_json::Value::as_object) else {
        return Err(failure());
    };
    if client.len() != 2
        || client
            .get("device_description")
            .and_then(serde_json::Value::as_str)
            != Some("Simulated browser")
        || !client
            .get("ip_address")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|ip| !ip.is_empty())
    {
        return Err(failure());
    }
    Ok(())
}

fn observe_identity(process: &Process, viewer: Account, user: &User) {
    // These are the verifier's actual results, not an account route or a
    // fabricated HTTP response. The viewer comes from the client fixture.
    let viewer = Some(viewer.id());
    process.observe_response(viewer, user.id.to_string().as_bytes());
    process.observe_response(viewer, user.username.as_str().as_bytes());
    if let Some(email) = &user.email {
        process.observe_response(viewer, email.as_str().as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sessions_body(session: WebSessionId, current: bool) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "items": [{
                "id": session.to_string(),
                "current": current,
                "created_at": 0,
                "expires_at": 2_592_000_000_000_i64,
                "last_used_at": 0,
                "client": {
                    "device_description": "Simulated browser",
                    "ip_address": "192.0.2.10"
                }
            }],
            "next_cursor": null
        }))
        .unwrap()
    }

    #[test]
    fn account_sessions_checker_accepts_own_current_row() {
        let admin =
            WebSessionId::from_timestamp(braid_types::Timestamp::from_unix_micros(0), [1; 10])
                .unwrap();
        let member =
            WebSessionId::from_timestamp(braid_types::Timestamp::from_unix_micros(0), [2; 10])
                .unwrap();
        for (account, own, foreign) in [
            (Account::Admin, admin, member),
            (Account::Member, member, admin),
        ] {
            check_sessions_response(account, own, foreign, &sessions_body(own, true)).unwrap();
        }
    }

    #[test]
    fn account_sessions_checker_rejects_swapped_private_responses() {
        let admin =
            WebSessionId::from_timestamp(braid_types::Timestamp::from_unix_micros(0), [1; 10])
                .unwrap();
        let member =
            WebSessionId::from_timestamp(braid_types::Timestamp::from_unix_micros(0), [2; 10])
                .unwrap();
        for (account, own, foreign) in [
            (Account::Admin, admin, member),
            (Account::Member, member, admin),
        ] {
            let swapped =
                check_sessions_response(account, own, foreign, &sessions_body(foreign, true));
            assert_eq!(
                swapped.unwrap_err().check(),
                "shell-account-sessions",
                "swapped response must fail for {account:?}"
            );
            check_sessions_response(account, own, foreign, &sessions_body(own, true)).unwrap();
        }
    }

    #[test]
    fn account_sessions_checker_rejects_noncurrent_own_row() {
        let own =
            WebSessionId::from_timestamp(braid_types::Timestamp::from_unix_micros(0), [1; 10])
                .unwrap();
        let foreign =
            WebSessionId::from_timestamp(braid_types::Timestamp::from_unix_micros(0), [2; 10])
                .unwrap();
        assert_eq!(
            check_sessions_response(Account::Admin, own, foreign, &sessions_body(own, false))
                .unwrap_err()
                .check(),
            "shell-account-sessions"
        );
    }
}
