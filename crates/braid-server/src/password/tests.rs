use super::*;
use braid_api::identity::{Password, Protocol, hash_password};
use braid_db::{
    AuditAction, LoginKey, NewUser, NewWebSession, PageLimit, PageRequest, PasswordAttempt,
    PasswordStatus, Request, SetupTokenHash, WebSessionHash,
};
use braid_db_mem::MemDb;
use braid_rt::{Clock, Duration};
use braid_types::{RequestId, Timestamp, UserId, WebSessionId};
use rt_tokio::{Executor, TokioRuntime};
use std::{
    net::Ipv4Addr,
    pin::Pin,
    task::{Context, Waker},
};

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
    let user = UserId::from_timestamp(rt.now(), [1; 10]).unwrap();
    let setup = [1; 32];
    let service = PasswordService::new(Arc::clone(&db), rt.clone()).unwrap();
    executor
        .block_on(rt.timeout(DEADLINE, async {
            db.rotate_setup_token(request().request, SetupTokenHash::from_bytes(setup))
                .await
                .unwrap();
            db.create_first_admin(
                request().request,
                SetupTokenHash::from_bytes(setup),
                NewUser {
                    id: user,
                    username: LoginKey::new("admin").unwrap(),
                    email: None,
                    password: hash,
                },
                NewWebSession {
                    id: WebSessionId::from_timestamp(rt.now(), [1; 10]).unwrap(),
                    hash: WebSessionHash::from_bytes([2; 32]),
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
            assert!(matches!(
                service.start(request(), correct).await.unwrap(),
                PasswordOutcome::Pending { .. }
            ));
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
