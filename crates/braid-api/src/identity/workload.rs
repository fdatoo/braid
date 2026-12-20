use super::*;
use crate::credentials::CredentialKind;
use braid_db::{
    AccountStatus, AuditAction, AuditResult, Db, DbError, IssuedCredential, LoginKey, Mutation,
    NewPendingPassword, NewUser, NewWebSession, OutboxKind, PageLimit, PageRequest,
    PasswordAttempt, PasswordHash, PasswordProof, PasswordStatus, PendingPasswordHash,
    PendingPasswordMetadata, Request, SetupTokenHash, SignInMethod, WebSessionClient,
    WebSessionHash,
};
use braid_db_mem::MemDb;
use braid_rt::{Clock, Duration, Runtime};
use braid_types::{Actor, PendingPasswordId, RequestId, Timestamp, UserId, WebSessionId};
use rt_sim::{SimRuntime, Simulation, Step};
use std::{
    io,
    net::{IpAddr, Ipv4Addr},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

const SOURCE: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 8));

struct ScriptVerifier {
    rt: SimRuntime,
    matches: bool,
}

impl PasswordVerifier for ScriptVerifier {
    async fn verify(&self, _job: PasswordVerification) -> io::Result<bool> {
        self.rt.sleep(Duration::from_millis(2)).await;
        Ok(self.matches)
    }
}

struct DetachedMismatch {
    rt: SimRuntime,
    completed: Arc<AtomicUsize>,
}

impl PasswordVerifier for DetachedMismatch {
    async fn verify(&self, job: PasswordVerification) -> io::Result<bool> {
        let (rt, completed) = (self.rt.clone(), Arc::clone(&self.completed));
        self.rt
            .spawn(async move {
                rt.sleep(Duration::from_millis(2)).await;
                drop(job);
                completed.fetch_add(1, Ordering::Relaxed);
                false
            })
            .join()
            .await
            .map_err(io::Error::other)
    }
}

struct NoVerification;

impl PasswordVerifier for NoVerification {
    async fn verify(&self, _: PasswordVerification) -> io::Result<bool> {
        panic!("a paused password attempt must not reach the verifier")
    }
}

struct PauseBoundaryClock {
    deadline: Timestamp,
    read_pause: AtomicBool,
}

impl Clock for PauseBoundaryClock {
    fn now(&self) -> Timestamp {
        // The first sample is the pair read. The next is the writer.
        if self.read_pause.swap(true, Ordering::Relaxed) {
            self.deadline
        } else {
            Timestamp::from_unix_micros(self.deadline.as_unix_micros() - 1)
        }
    }

    fn monotonic_micros(&self) -> u64 {
        0
    }
}

fn user(n: u8) -> UserId {
    UserId::from_timestamp(Timestamp::from_unix_micros(0), [n; 10]).unwrap()
}

fn request() -> Request {
    Request {
        id: RequestId::from_timestamp(Timestamp::from_unix_micros(0), [1; 10]).unwrap(),
    }
}

fn mutation() -> Mutation {
    Mutation {
        request: request(),
        actor: Actor::User { user: user(1) },
    }
}

fn page<C>() -> PageRequest<C> {
    PageRequest {
        after: None,
        limit: PageLimit::new(32).unwrap(),
    }
}

fn attempt(login: &str) -> PasswordAttempt {
    PasswordAttempt::new(LoginKey::new(login).unwrap(), SOURCE)
}

async fn provision(db: &MemDb) {
    fn account(n: u8, login: &str) -> NewUser {
        NewUser {
            id: user(n),
            username: LoginKey::new(login).unwrap(),
            email: None,
            password: PasswordHash::from_phc("scripted verifier fixture".into()),
        }
    }
    db.rotate_setup_token(
        request(),
        IssuedCredential {
            hash: SetupTokenHash::from_bytes([1; 32]),
            display_hint: [1; 4],
        },
    )
    .await
    .unwrap();
    db.create_first_admin(
        request(),
        SetupTokenHash::from_bytes([1; 32]),
        account(1, "admin"),
        NewWebSession {
            id: WebSessionId::from_timestamp(Timestamp::from_unix_micros(0), [1; 10]).unwrap(),
            hash: WebSessionHash::from_bytes([1; 32]),
            display_hint: [1; 4],
            client: WebSessionClient::new("Test browser", SOURCE),
        },
    )
    .await
    .unwrap();
    db.create_user(mutation(), account(2, "person"))
        .await
        .unwrap();
}

async fn submit(
    service: &PasswordSignIn,
    db: &Arc<MemDb>,
    rt: &SimRuntime,
    protocol: Protocol,
    login: &str,
    matches: bool,
) -> Result<PasswordOutcome, PasswordSignInError> {
    submit_with(
        service,
        db,
        rt,
        protocol,
        login,
        Arc::new(ScriptVerifier {
            rt: rt.clone(),
            matches,
        }),
    )
    .await
}

async fn submit_with(
    service: &PasswordSignIn,
    db: &Arc<MemDb>,
    rt: &SimRuntime,
    protocol: Protocol,
    login: &str,
    verifier: Arc<impl PasswordVerifier + 'static>,
) -> Result<PasswordOutcome, PasswordSignInError> {
    let body =
        serde_json::to_vec(&serde_json::json!({"login": login, "password": "secret"})).unwrap();
    service
        .start(
            Arc::clone(db),
            rt,
            verifier,
            PasswordRequest {
                request: request(),
                source: SOURCE,
                protocol,
            },
            PasswordSignInBody::parse_json(&body).unwrap(),
        )
        .await
}

#[test]
fn dst_d47_cancelled_attempts_still_commit_pause_and_audit() {
    for seed in crate::simulation_seeds() {
        simulate(seed, async |rt, db| {
            provision(&db).await;
            let service = PasswordSignIn::default();
            let completed = Arc::new(AtomicUsize::new(0));
            let verifier = Arc::new(DetachedMismatch {
                rt: rt.clone(),
                completed: Arc::clone(&completed),
            });
            for attempt in 1..=5 {
                let reply = rt
                    .timeout(
                        Duration::from_millis(1),
                        submit_with(
                            &service,
                            &db,
                            &rt,
                            Protocol::WebPassword,
                            "person",
                            Arc::clone(&verifier),
                        ),
                    )
                    .await;
                assert!(
                    reply.is_err(),
                    "the request must cancel before verification finishes"
                );
                assert_eq!(completed.load(Ordering::Relaxed), attempt - 1);
                rt.sleep(Duration::from_millis(2)).await;
                assert_eq!(completed.load(Ordering::Relaxed), attempt);
            }

            let recovered = Arc::new(db.crash_and_restart(rt.clone()).unwrap());
            let deadline = Timestamp::from_unix_micros(900_014_000);
            assert_eq!(
                recovered.password_status(&attempt("person")).await.unwrap(),
                PasswordStatus::Paused { until: deadline },
            );
            let audit = recovered.list_audit(page()).await.unwrap();
            let outbox = recovered.read_outbox(page()).await.unwrap();
            let failure_rows: Vec<_> = audit
                .items
                .iter()
                .filter(|row| {
                    row.action == AuditAction::PasswordFailure
                        && row.actor == Actor::Anonymous
                        && row.result == AuditResult::Denied
                })
                .collect();
            assert_eq!(failure_rows.len(), 4);
            let lockout = audit.items.last().unwrap();
            assert_eq!(lockout.actor, Actor::Anonymous);
            assert_eq!(lockout.result, AuditResult::LockedOut);
            assert!(
                matches!(lockout.action, AuditAction::PasswordLockout(_, until) if until == deadline)
            );
            assert_eq!(
                outbox.items.last().unwrap().kind,
                OutboxKind::Change(lockout.action.clone())
            );
            assert_eq!(
                outbox
                    .items
                    .iter()
                    .filter_map(|event| {
                        (event.kind == OutboxKind::Change(AuditAction::PasswordFailure))
                            .then_some(event.seq)
                    })
                    .collect::<Vec<_>>(),
                failure_rows.iter().map(|row| row.seq).collect::<Vec<_>>(),
            );
            assert!(matches!(
                submit(&service, &recovered, &rt, Protocol::WebPassword, "person", true).await.unwrap(),
                PasswordOutcome::Paused { until } if until == deadline
            ));
        });
    }
}

fn settle(sim: &mut Simulation) {
    for _ in 0..128 {
        match sim.step() {
            Step::Complete => return,
            Step::Stalled => panic!("password workload stalled"),
            Step::Polled | Step::AdvancedTime => {}
        }
    }
    panic!("password workload did not settle");
}

fn simulate<F: Future<Output = ()> + Send + 'static>(
    seed: u64,
    workload: impl FnOnce(SimRuntime, Arc<MemDb>) -> F,
) {
    let mut sim = Simulation::new(seed);
    let runtime = sim.runtime();
    let db = Arc::new(MemDb::new(runtime.clone()));
    runtime.spawn_detached(workload(runtime.clone(), db));
    settle(&mut sim);
}

#[test]
fn dst_d47_unknown_and_known_password_failures_are_observationally_identical() {
    for seed in crate::simulation_seeds() {
        for login in ["  Person ", " Unknown "] {
            simulate(seed, async |rt, db| {
                provision(&db).await;
                let service = PasswordSignIn::default();
                for expected in (1..=4).rev() {
                    assert!(matches!(
                        submit(&service, &db, &rt, Protocol::WebPassword, login, false).await.unwrap(),
                        PasswordOutcome::InvalidCredentials { remaining } if remaining == expected
                    ));
                }
                let deadline = Timestamp::from_unix_micros(900_010_000);
                for _ in 0..4 {
                    assert!(matches!(
                        submit(&service, &db, &rt, Protocol::WebPassword, login, false).await.unwrap(),
                        PasswordOutcome::Paused { until } if until == deadline
                    ));
                }
                assert!(matches!(
                    submit(&service, &db, &rt, Protocol::WebPassword, login, false)
                        .await
                        .unwrap(),
                    PasswordOutcome::PrehashLimited
                ));
                assert_eq!(rt.monotonic_micros(), 10_000);
                assert_eq!(
                    db.password_status(&attempt(login)).await.unwrap(),
                    PasswordStatus::Paused { until: deadline }
                );
                let audit = db.list_audit(page()).await.unwrap();
                assert_eq!(
                    audit
                        .items
                        .iter()
                        .filter(|entry| entry.action == AuditAction::PasswordFailure
                            && entry.actor == Actor::Anonymous)
                        .count(),
                    4
                );
                assert_eq!(audit.items[7].result, AuditResult::LockedOut);
                assert_eq!(audit.items.len(), 12);
                for denial in &audit.items[8..] {
                    assert_eq!(
                        denial.action,
                        AuditAction::SignInDenied(SignInMethod::Password)
                    );
                    assert_eq!(denial.actor, Actor::Anonymous);
                    assert_eq!(denial.result, AuditResult::Denied);
                }
                assert!(
                    db.list_web_sessions(user(2), page())
                        .await
                        .unwrap()
                        .items
                        .is_empty()
                );
            });
        }
    }
}

#[test]
fn dst_d47_paused_denial_crossing_deadline_does_not_charge_a_failure() {
    simulate(42, async |rt, db| {
        provision(&db).await;
        let pair = attempt("person");
        for _ in 0..5 {
            db.record_password_failure(request(), pair.clone())
                .await
                .unwrap();
        }
        let PasswordStatus::Paused { until } = db.password_status(&pair).await.unwrap() else {
            panic!("setup did not pause the pair");
        };
        let db = Arc::new(
            db.crash_and_restart(PauseBoundaryClock {
                deadline: until,
                read_pause: AtomicBool::new(false),
            })
            .unwrap(),
        );
        let outcome = submit_with(
            &PasswordSignIn::default(),
            &db,
            &rt,
            Protocol::WebPassword,
            "person",
            Arc::new(NoVerification),
        )
        .await
        .unwrap();
        assert!(
            matches!(outcome, PasswordOutcome::Paused { until: observed } if observed == until)
        );
        assert_eq!(
            db.password_status(&pair).await.unwrap(),
            PasswordStatus::Ready { remaining: 5 }
        );

        let audit = db.list_audit(page()).await.unwrap().items;
        assert_eq!(audit.len(), 9);
        let denial = audit.last().unwrap();
        assert_eq!(
            denial.action,
            AuditAction::SignInDenied(SignInMethod::Password)
        );
        assert_eq!(denial.recorded_at, until);
        assert_eq!(denial.request, request());
        assert_eq!(denial.actor, Actor::Anonymous);
        assert_eq!(denial.result, AuditResult::Denied);
        let outbox = db.read_outbox(page()).await.unwrap().items;
        assert_eq!(outbox.len(), audit.len());
        let event = outbox.last().unwrap();
        assert_eq!(event.seq, denial.seq);
        assert_eq!(event.kind, OutboxKind::Change(denial.action.clone()));
    });
}

#[test]
fn dst_ad_6_disabled_account_is_denied_before_or_during_password_verification() {
    for seed in crate::simulation_seeds() {
        for during_verification in [false, true] {
            simulate(seed, async move |rt, db| {
                provision(&db).await;
                if during_verification {
                    let (clock, writer) = (rt.clone(), db.clone());
                    rt.spawn_detached(async move {
                        clock.sleep(Duration::from_millis(1)).await;
                        writer.disable_user(mutation(), user(2)).await.unwrap();
                    });
                } else {
                    db.disable_user(mutation(), user(2)).await.unwrap();
                }
                let service = PasswordSignIn::default();
                let decision = submit(&service, &db, &rt, Protocol::WebPassword, "person", true)
                    .await
                    .unwrap();
                assert!(matches!(
                    decision,
                    PasswordOutcome::InvalidCredentials { .. }
                ));
                assert_eq!(
                    db.lookup_login(attempt("person").login())
                        .await
                        .unwrap()
                        .unwrap()
                        .user
                        .status,
                    AccountStatus::Disabled,
                );
                assert!(
                    db.list_web_sessions(user(2), page())
                        .await
                        .unwrap()
                        .items
                        .is_empty()
                );
                let final_audit = db.list_audit(page()).await.unwrap().items.pop().unwrap();
                let expected = if during_verification {
                    AuditAction::SignInDenied(SignInMethod::Password)
                } else {
                    AuditAction::PasswordFailure
                };
                assert_eq!(final_audit.action, expected);
                assert_eq!(final_audit.result, AuditResult::Denied);
            });
        }
    }
}

#[test]
fn wa_4_password_shell_never_checks_credentials_for_noninteractive_protocols() {
    simulate(42, async |rt, db| {
        let service = PasswordSignIn::default();
        for protocol in [
            Protocol::Git,
            Protocol::Lfs,
            Protocol::Api,
            Protocol::Registry,
        ] {
            let decision = submit(&service, &db, &rt, protocol, "person", true)
                .await
                .unwrap();
            assert!(matches!(decision, PasswordOutcome::UnsupportedProtocol));
        }
        assert_eq!(rt.monotonic_micros(), 0);
        assert!(db.list_audit(page()).await.unwrap().items.is_empty());
    });
}

#[test]
fn dst_pending_password_bearer_is_exposed_only_after_commit_and_keeps_failures() {
    simulate(42, async |rt, db| {
        provision(&db).await;
        let service = PasswordSignIn::default();
        let attempt = attempt("person");
        db.record_password_failure(request(), attempt.clone())
            .await
            .unwrap();
        db.fail_next_transaction().unwrap();
        let decision = submit(&service, &db, &rt, Protocol::WebPassword, "person", true).await;
        assert!(matches!(
            decision,
            Err(PasswordSignInError::Database(DbError::Storage(_)))
        ));
        assert_eq!(db.list_audit(page()).await.unwrap().items.len(), 4);
        assert_eq!(db.read_outbox(page()).await.unwrap().items.len(), 4);
        assert!(
            db.list_pending_passwords(user(2), page())
                .await
                .unwrap()
                .items
                .is_empty()
        );

        let decision = submit(&service, &db, &rt, Protocol::WebPassword, "person", true)
            .await
            .unwrap();
        let PasswordOutcome::Pending {
            continuation,
            expires_at,
        } = decision
        else {
            panic!("failed to commit password continuation");
        };
        assert_eq!(expires_at, Timestamp::from_unix_micros(300_004_000));
        let bearer = continuation.bearer();
        let digest = CredentialKind::PendingPassword.digest(bearer).unwrap();
        assert!(CredentialKind::WebSession.digest(bearer).is_none());
        let secret = bearer
            .strip_prefix(CredentialKind::PendingPassword.wire_prefix())
            .unwrap();
        let display_hint: [u8; 4] = hex::decode(&secret[..8]).unwrap().try_into().unwrap();
        assert_eq!(
            db.list_pending_passwords(user(2), page())
                .await
                .unwrap()
                .items,
            [PendingPasswordMetadata {
                id: continuation.selector(),
                expires_at,
                display_hint,
            }]
        );
        let auth_version = db
            .lookup_login(attempt.login())
            .await
            .unwrap()
            .unwrap()
            .user
            .auth_version;
        let duplicate = db
            .begin_password_sign_in(
                request(),
                PasswordProof {
                    user: user(2),
                    auth_version,
                    attempt: attempt.clone(),
                    expires_at,
                },
                NewPendingPassword {
                    id: PendingPasswordId::from_timestamp(expires_at, [0; 10]).unwrap(),
                    issued: IssuedCredential {
                        hash: PendingPasswordHash::from_bytes(*digest.as_bytes()),
                        display_hint,
                    },
                },
            )
            .await;
        assert!(matches!(duplicate, Err(DbError::Conflict)));
        assert_eq!(
            db.password_status(&attempt).await.unwrap(),
            PasswordStatus::Ready { remaining: 4 }
        );
        let audit = db.list_audit(page()).await.unwrap().items;
        assert_eq!(audit.len(), 5);
        assert_eq!(audit[4].action, AuditAction::PasswordAccepted(user(2)));
        assert_eq!(audit[4].actor, Actor::Anonymous);
        assert_eq!(
            db.read_outbox(page()).await.unwrap().items.len(),
            audit.len()
        );
        assert!(
            db.list_web_sessions(user(2), page())
                .await
                .unwrap()
                .items
                .is_empty()
        );
    });
}

#[test]
fn dst_password_sign_in_crashes_before_commit_or_before_reply() {
    for seed in crate::simulation_seeds() {
        for after_commit in [false, true] {
            let mut sim = Simulation::new(seed);
            let rt = sim.runtime();
            let db = Arc::new(MemDb::new(rt.clone()));
            let writer = Arc::clone(&db);
            let (send, mut reply) = braid_rt::oneshot::channel();
            rt.clone().spawn_detached(async move {
                provision(&writer).await;
                let service = PasswordSignIn::default();
                let outcome = submit(
                    &service,
                    &writer,
                    &rt,
                    Protocol::WebPassword,
                    "person",
                    true,
                )
                .await
                .unwrap();
                // Model transport delay after the handler returns.
                rt.sleep(Duration::from_secs(1)).await;
                let _ = send.send(outcome);
            });
            assert_eq!(sim.step(), Step::Polled);
            assert_eq!(sim.step(), Step::Polled);
            if after_commit {
                assert_eq!(sim.step(), Step::AdvancedTime);
                assert_eq!(sim.step(), Step::Polled);
                assert_eq!(sim.step(), Step::Polled);
            }
            assert!(matches!(reply.try_recv(), Ok(None)));
            sim.crash_and_restart(|clock| async move {
                let recovered = db.crash_and_restart(clock).unwrap();
                let audit = recovered.list_audit(page()).await.unwrap().items;
                assert_eq!(audit.len(), 3 + usize::from(after_commit));
                assert_eq!(
                    recovered.read_outbox(page()).await.unwrap().items.len(),
                    audit.len()
                );
                assert_eq!(
                    audit
                        .iter()
                        .any(|entry| entry.action == AuditAction::PasswordAccepted(user(2))),
                    after_commit,
                );
                assert!(
                    recovered
                        .list_web_sessions(user(2), page())
                        .await
                        .unwrap()
                        .items
                        .is_empty()
                );
            });
            settle(&mut sim);
            assert!(reply.try_recv().is_err());
        }
    }
}
