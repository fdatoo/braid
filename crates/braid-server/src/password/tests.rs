use super::*;
use braid_api::credentials::{
    CredentialKind, CredentialSubject, authenticate_web_session, mint, present_pending_password,
};
use braid_api::identity::{Password, PasswordVerification, Protocol, hash_password};
use braid_db::{
    AuditAction, AuditFilter, AuditResult, IssuedCredential, LoginKey, Mutation, NewUser,
    NewWebSession, PageLimit, PageRequest, PasswordAttempt, PasswordCompletion, PasswordFactor,
    PasswordStatus, Request, SetupTokenHash, SignInAttempt, SignInOutcome, WebSession,
    WebSessionClient, WebSessionHash,
};
use braid_db_mem::MemDb;
use braid_db_sqlite::SqliteDb;
use braid_rt::{Clock, Duration};
use braid_types::{Actor, RequestId, Timestamp, UserId, WebSessionId};
use rt_tokio::{Executor, TokioRuntime};
use std::{
    net::Ipv4Addr,
    pin::Pin,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Waker},
};

struct CountingMismatch(AtomicUsize);

impl PasswordVerifier for CountingMismatch {
    async fn verify(&self, _: PasswordVerification) -> std::io::Result<bool> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(false)
    }
}

struct WriterGate {
    entered: braid_rt::oneshot::Sender<()>,
    resume: std::sync::mpsc::Receiver<()>,
}

#[derive(Clone)]
struct GatedClock {
    rt: TokioRuntime,
    next: Arc<Mutex<Option<WriterGate>>>,
}

impl Clock for GatedClock {
    fn now(&self) -> Timestamp {
        let gate = self.next.lock().unwrap().take();
        if let Some(gate) = gate {
            gate.entered.send(()).unwrap();
            gate.resume
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
        }
        self.rt.now()
    }

    fn monotonic_micros(&self) -> u64 {
        self.rt.monotonic_micros()
    }
}

#[test]
fn d47_prehash_denial_waits_for_bounded_writer_and_only_admitted_work_survives_cancellation() {
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    let dir = tempfile::tempdir().unwrap();
    executor.block_on(async {
        let clock = GatedClock {
            rt: rt.clone(),
            next: Arc::default(),
        };
        let db = Arc::new(
            SqliteDb::open_with_clock(&rt, dir.path(), clock.clone())
                .await
                .unwrap(),
        );
        let service = PasswordSignIn::default();
        let verifier = Arc::new(CountingMismatch(AtomicUsize::new(0)));
        let ctx = |tag| PasswordRequest {
            request: Request {
                id: RequestId::from_timestamp(Timestamp::from_unix_micros(0), [tag; 10]).unwrap(),
            },
            ..request()
        };
        for i in 0..8 {
            assert!(matches!(
                service
                    .start(
                        db.clone(),
                        &rt,
                        verifier.clone(),
                        ctx(i),
                        body(&format!(r#"{{"login":"warmup-{i}","password":"unused"}}"#))
                    )
                    .await
                    .unwrap(),
                PasswordOutcome::InvalidCredentials { remaining: 4 },
            ));
        }
        let (entered, busy) = braid_rt::oneshot::channel();
        let (resume, release) = std::sync::mpsc::channel();
        *clock.next.lock().unwrap() = Some(WriterGate {
            entered,
            resume: release,
        });
        let mutation = || Mutation {
            actor: Actor::Anonymous,
            request: request().request,
        };
        let writer = rt.spawn({
            let db = db.clone();
            async move { db.append_outbox(mutation()).await }
        });
        busy.await.unwrap();

        let submit =
            |tag| service.start(db.clone(), &rt, verifier.clone(), ctx(tag), missing_login());
        let mut accepted = Box::pin(submit(9));
        poll_pending(accepted.as_mut());
        drop(accepted);

        // The writer has 1,024 queue slots and cannot drain while gated.
        // Leave enough requests pending to fill it, then cancel at admission.
        let queued: Vec<_> = (0..2048)
            .map(|_| {
                let mut future = Box::pin(db.append_outbox(mutation()));
                poll_pending(future.as_mut());
                future
            })
            .collect();
        let mut waiting = Box::pin(submit(10));
        poll_pending(waiting.as_mut());
        drop(waiting);
        drop(queued);
        resume.send(()).unwrap();
        writer.join().await.unwrap().unwrap();
        db.append_outbox(mutation()).await.unwrap();

        let audit_for = async |tag| {
            db.list_filtered_audit(
                PageRequest {
                    after: None,
                    limit: PageLimit::new(2).unwrap(),
                },
                AuditFilter {
                    request_id: Some(ctx(tag).request.id),
                    ..AuditFilter::default()
                },
            )
            .await
            .unwrap()
            .items
        };
        let accepted = audit_for(9).await;
        assert_eq!(accepted.len(), 1);
        assert_eq!(accepted[0].actor, Actor::Anonymous);
        assert_eq!(accepted[0].result, AuditResult::Denied);
        assert_eq!(
            accepted[0].action,
            AuditAction::SignInDenied(braid_db::SignInMethod::Password)
        );
        assert!(audit_for(10).await.is_empty());
        assert_eq!(verifier.0.load(Ordering::Relaxed), 8);
        let pair = PasswordAttempt::new(LoginKey::new("missing").unwrap(), request().source);
        assert_eq!(
            db.password_status(&pair).await.unwrap(),
            PasswordStatus::Ready { remaining: 5 }
        );
    });
}

const DEADLINE: Duration = Duration::from_secs(30);

fn request() -> PasswordRequest {
    PasswordRequest {
        request: Request {
            id: RequestId::from_timestamp(Timestamp::from_unix_micros(0), [1; 10]).unwrap(),
        },
        protocol: Protocol::WebPassword,
        source: Ipv4Addr::new(192, 0, 2, 1).into(),
    }
}

fn body(raw: &str) -> PasswordSignInBody {
    PasswordSignInBody::parse_json(raw.as_bytes()).unwrap()
}

fn missing_login() -> PasswordSignInBody {
    body(r#"{"login":"missing","password":"correct password"}"#)
}

async fn status(db: &MemDb, login: &str) -> PasswordStatus {
    let attempt = PasswordAttempt::new(LoginKey::new(login).unwrap(), request().source);
    db.password_status(&attempt).await.unwrap()
}

fn poll_pending<F: Future>(future: Pin<&mut F>) {
    assert!(
        future
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
}

fn controlled_service(
    runtime: TokioRuntime,
) -> (PasswordService<MemDb, TokioRuntime>, mpsc::Receiver<Job>) {
    let (worker, inbox) = PasswordWorker::channel();
    let service = PasswordService {
        db: Arc::new(MemDb::new(runtime.clone())),
        runtime,
        sign_in: PasswordSignIn::default(),
        verifier: Arc::new(worker),
    };
    (service, inbox)
}

#[test]
fn live_service_checks_real_and_dummy_records() {
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    let db = Arc::new(MemDb::new(rt.clone()));
    let password = Password::new("correct password".into()).unwrap();
    let hash = hash_password(&password, &rt).unwrap();
    let now = rt.now();
    let user = UserId::from_timestamp(now, [1; 10]).unwrap();
    let setup = mint(
        CredentialKind::SetupToken,
        CredentialSubject::Instance,
        None,
        &rt,
    )
    .unwrap();
    let setup_hash = || SetupTokenHash::from_bytes(*setup.stored().digest().as_bytes());
    let session_id = WebSessionId::from_timestamp(now, [1; 10]).unwrap();
    let expires_at = WebSession::expiry_for_grant(now).unwrap();
    let cookie = mint(
        CredentialKind::WebSession,
        CredentialSubject::Account(user),
        Some(expires_at),
        &rt,
    )
    .unwrap();
    let service = PasswordService::new(Arc::clone(&db), rt.clone()).unwrap();
    executor
        .block_on(rt.timeout(DEADLINE, async {
            db.rotate_setup_token(
                request().request,
                IssuedCredential {
                    hash: setup_hash(),
                    display_hint: setup.stored().metadata().display_hint,
                },
            )
            .await
            .unwrap();
            db.create_first_admin(
                request().request,
                setup_hash(),
                NewUser {
                    id: user,
                    username: LoginKey::new("admin").unwrap(),
                    email: None,
                    password: hash,
                },
                NewWebSession {
                    id: session_id,
                    hash: WebSessionHash::from_bytes(*cookie.stored().digest().as_bytes()),
                    display_hint: cookie.stored().metadata().display_hint,
                    client: WebSessionClient::new("Test browser", "192.0.2.10".parse().unwrap()),
                },
            )
            .await
            .unwrap();

            let wrong = body(r#"{"login":"admin","password":"wrong password"}"#);
            assert!(matches!(
                service.start(request(), wrong).await.unwrap(),
                PasswordOutcome::InvalidCredentials { remaining: 4 }
            ));
            assert!(matches!(
                service.start(request(), missing_login()).await.unwrap(),
                PasswordOutcome::InvalidCredentials { remaining: 4 }
            ));
            let correct = body(r#"{"login":"admin","password":"correct password"}"#);
            let PasswordOutcome::Pending { continuation, .. } =
                service.start(request(), correct).await.unwrap()
            else {
                panic!("worker did not issue a password continuation");
            };
            let sessions = db
                .list_web_sessions(
                    user,
                    PageRequest {
                        after: None,
                        limit: PageLimit::new(16).unwrap(),
                    },
                )
                .await
                .unwrap();
            assert_eq!(sessions.items.len(), 1);
            assert_eq!(sessions.items[0].id, session_id);
            assert_eq!(
                status(&db, "admin").await,
                PasswordStatus::Ready { remaining: 4 }
            );
            assert_eq!(
                status(&db, "missing").await,
                PasswordStatus::Ready { remaining: 4 }
            );
            let audit = db
                .list_audit(PageRequest {
                    after: None,
                    limit: PageLimit::new(16).unwrap(),
                })
                .await
                .unwrap();
            assert!(
                audit
                    .items
                    .into_iter()
                    .map(|row| row.action)
                    .collect::<Vec<_>>()
                    .ends_with(&[
                        AuditAction::PasswordFailure,
                        AuditAction::PasswordFailure,
                        AuditAction::PasswordAccepted(user)
                    ])
            );

            let pending = present_pending_password(
                continuation.selector(),
                continuation.bearer(),
                request().source,
            )
            .unwrap();
            let context = db.lookup_pending_password(&pending).await.unwrap().unwrap();
            assert_eq!(context.user, user);
            assert!(context.totp.is_none());
            let now = rt.now();
            let id = WebSessionId::from_timestamp(now, [2; 10]).unwrap();
            let issued = mint(
                CredentialKind::WebSession,
                CredentialSubject::Account(user),
                Some(WebSession::expiry_for_grant(now).unwrap()),
                &rt,
            )
            .unwrap();
            let committed = db
                .complete_password_sign_in(
                    request().request,
                    SignInAttempt::Prepared {
                        proof: PasswordCompletion {
                            pending,
                            factor: PasswordFactor::PasswordOnly,
                        },
                        session: NewWebSession {
                            id,
                            hash: WebSessionHash::from_bytes(*issued.stored().digest().as_bytes()),
                            display_hint: issued.stored().metadata().display_hint,
                            client: WebSessionClient::new("Test browser", request().source),
                        },
                    },
                )
                .await
                .unwrap();
            assert!(matches!(committed.value, SignInOutcome::Granted(session) if session.id == id));
            assert_eq!(
                authenticate_web_session(db.as_ref(), id, issued.bearer())
                    .await
                    .unwrap()
                    .unwrap()
                    .id,
                user
            );
            assert_eq!(
                status(&db, "admin").await,
                PasswordStatus::Ready { remaining: 5 }
            );
            assert_eq!(
                status(&db, "missing").await,
                PasswordStatus::Ready { remaining: 4 }
            );
        }))
        .unwrap();
}

#[test]
fn d47_cancelled_request_still_accounts_for_admitted_password() {
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    let (service, mut inbox) = controlled_service(rt.clone());
    executor
        .block_on(rt.timeout(DEADLINE, async {
            let mut first = Box::pin(service.start(request(), missing_login()));
            poll_pending(first.as_mut());
            let job = inbox.recv().await.unwrap();
            drop(first);

            assert!(matches!(
                service.start(request(), missing_login()).await.unwrap(),
                PasswordOutcome::PrehashLimited
            ));
            assert_eq!(
                status(&service.db, "missing").await,
                PasswordStatus::Ready { remaining: 5 }
            );

            assert!(service.verifier.jobs.try_send(job).is_ok());
            drop(PasswordWorker::spawn(inbox).unwrap());
            while status(&service.db, "missing").await == (PasswordStatus::Ready { remaining: 5 }) {
                rt.sleep(Duration::from_millis(1)).await;
            }
            assert_eq!(
                status(&service.db, "missing").await,
                PasswordStatus::Ready { remaining: 4 }
            );
        }))
        .unwrap();
}

#[test]
fn worker_drains_on_close_and_keeps_lease_after_accounting_executor_stops() {
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    let (service, mut inbox) = controlled_service(rt.clone());
    let job = executor
        .block_on(rt.timeout(DEADLINE, async {
            let mut first = Box::pin(service.start(request(), missing_login()));
            poll_pending(first.as_mut());
            inbox.recv().await.unwrap()
        }))
        .unwrap();
    drop(executor);

    // The service still samples its original clock. This executor only drives
    // the test, and admission must reject before trying to spawn any work.
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    let worker = executor
        .block_on(rt.timeout(DEADLINE, async {
            assert!(matches!(
                service.start(request(), missing_login()).await.unwrap(),
                PasswordOutcome::PrehashLimited
            ));
            let Job {
                verification,
                reply: abandoned,
            } = job;
            drop(abandoned);
            let (reply, result) = oneshot::channel();
            assert!(
                service
                    .verifier
                    .jobs
                    .try_send(Job {
                        verification,
                        reply
                    })
                    .is_ok()
            );
            // Last sender closes the queue but must not discard the accepted job.
            drop(service);
            let worker = PasswordWorker::spawn(inbox).unwrap();
            assert!(!result.await.unwrap());
            while !worker.is_finished() {
                rt.sleep(Duration::from_millis(1)).await;
            }
            worker
        }))
        .unwrap();
    worker.join().unwrap();
}

#[test]
fn full_closed_and_lost_work_report_infrastructure_failure_without_charging_the_pair() {
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    let (service, mut inbox) = controlled_service(rt.clone());
    // Use a separate admission scope to exercise the worker's own backstop.
    let other = PasswordService {
        db: Arc::clone(&service.db),
        runtime: rt.clone(),
        sign_in: PasswordSignIn::default(),
        verifier: Arc::clone(&service.verifier),
    };
    executor.block_on(rt.timeout(DEADLINE, async {
        let mut first = Box::pin(service.start(request(), missing_login()));
        poll_pending(first.as_mut());
        let accepted = inbox.recv().await.unwrap();
        assert!(service.verifier.jobs.try_send(accepted).is_ok());

        assert!(matches!(
            other.start(request(), missing_login()).await,
            Err(PasswordSignInError::Verification(error)) if error.kind() == io::ErrorKind::WouldBlock
        ));
        drop(inbox);
        assert!(matches!(
            first.await,
            Err(PasswordSignInError::Verification(error)) if error.kind() == io::ErrorKind::BrokenPipe
        ));
        assert!(matches!(
            service.start(request(), missing_login()).await,
            Err(PasswordSignInError::Verification(error)) if error.kind() == io::ErrorKind::BrokenPipe
        ));
        assert_eq!(status(&service.db, "missing").await, PasswordStatus::Ready { remaining: 5 });
    })).unwrap();
}
