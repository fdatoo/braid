//! Browser replay and live authorization against the simulated runtime and Db.

use braid_authz::Principal;
use braid_db::{
    Db, LoginKey, Mutation, NewUser, NewWebSession, OutboxSeq, PageLimit, PasswordHash, Request,
    SetupTokenHash, SubscriberId, WebSessionHash,
};
use braid_db_mem::MemDb;
use braid_outbox::{
    Wake,
    live::{Cursor, Frame, Live, StreamId},
};
use braid_rt::{Duration, Runtime};
use braid_types::{Actor, ErrorCode, RequestId, Timestamp, UserId, WebSessionId};
use rt_sim::{SimRuntime, Simulation, Step};
use std::{future::ready, num::NonZeroU64};

#[test]
fn dst_account_replay_and_wa_5_midstream_revocation() {
    simulate(|rt| async move {
        let db = MemDb::new(rt.clone());
        let owner = claim(&db).await;
        let wake = Wake::default();
        let live = Live::new(wake.clone());
        let identity = || async {
            Ok(db
                .lookup_web_session(session(1), &hash())
                .await
                .unwrap()
                .map(|user| principal(user.id)))
        };
        let mut stream = live.open(&db, id(10), owner, Cursor::Fresh).await.unwrap();
        assert_eq!(
            stream.next(&db, &rt, identity).await.unwrap(),
            Frame::Ready {
                id: id(10),
                baseline: Some(seq(2))
            },
        );

        let other = db
            .create_user(mutation(owner), new_user(2))
            .await
            .unwrap()
            .value
            .id;
        let first = set_password(&db, owner).await;
        // The first POST is deliberately after both commits. An empty list
        // leaves the original cursor parked, even over a heartbeat.
        assert_eq!(live.replace(other, id(10), true), Err(ErrorCode::NotFound));
        assert_eq!(
            stream.next(&db, &rt, identity).await.unwrap(),
            Frame::Heartbeat,
        );
        live.replace(owner, id(10), true).unwrap();
        assert_eq!(
            stream.next(&db, &rt, identity).await.unwrap(),
            Frame::Change {
                user: owner,
                seq: first
            },
        );
        drop(stream);
        assert_eq!(live.replace(owner, id(10), true), Err(ErrorCode::NotFound));
        let second = set_password(&db, owner).await;
        let mut stream = live
            .open(&db, id(11), owner, Cursor::After(Some(first)))
            .await
            .unwrap();
        assert_eq!(
            stream.next(&db, &rt, identity).await.unwrap(),
            Frame::Ready {
                id: id(11),
                baseline: Some(first)
            },
        );
        live.replace(owner, id(11), true).unwrap();
        assert_eq!(
            stream.next(&db, &rt, identity).await.unwrap(),
            Frame::Change {
                user: owner,
                seq: second
            },
        );
        let writer = {
            let (rt, db) = (rt.clone(), db.clone());
            rt.clone().spawn(async move {
                rt.sleep(Duration::from_millis(5)).await;
                // No wake: delivery still has to notice the commit.
                set_password(&db, owner).await
            })
        };
        assert_eq!(
            stream.next(&db, &rt, identity).await.unwrap(),
            Frame::Change {
                user: owner,
                seq: seq(6)
            },
        );
        assert_eq!(writer.join().await.unwrap(), seq(6));
        wake.after_commit(db.revoke_web_session(mutation(owner), session(1), session(1)))
            .await
            .unwrap();
        assert_eq!(
            stream.next(&db, &rt, identity).await,
            Err(ErrorCode::Unauthenticated),
            "the revocation event itself must not be sent to the revoked session",
        );
    });
}

#[test]
fn dst_wa_5_bulk_revocation_updates_only_the_surviving_session() {
    simulate(|rt| async move {
        let db = MemDb::new(rt.clone());
        let owner = claim(&db).await;
        sign_in_again(&db, owner).await;
        let wake = Wake::default();
        let live = Live::new(wake.clone());
        let identity = async |n| {
            Ok(db
                .lookup_web_session(session(n), &WebSessionHash::from_bytes([n; 32]))
                .await
                .unwrap()
                .map(|user| principal(user.id)))
        };
        let mut current = live.open(&db, id(10), owner, Cursor::Fresh).await.unwrap();
        let mut other = live.open(&db, id(11), owner, Cursor::Fresh).await.unwrap();
        for (stream, n) in [(&mut current, 1), (&mut other, 2)] {
            assert!(matches!(
                stream.next(&db, &rt, || identity(n)).await.unwrap(),
                Frame::Ready { .. }
            ));
            live.replace(owner, id(9 + n), true).unwrap();
        }
        let revoked = wake
            .after_commit(db.revoke_other_web_sessions(mutation(owner), session(1)))
            .await
            .unwrap();
        assert_eq!(revoked.value, 1);
        assert_eq!(
            current.next(&db, &rt, || identity(1)).await.unwrap(),
            Frame::Change {
                user: owner,
                seq: revoked.seq
            }
        );
        assert_eq!(
            other.next(&db, &rt, || identity(2)).await,
            Err(ErrorCode::Unauthenticated)
        );
    });
}

async fn sign_in_again(db: &impl Db, owner: UserId) {
    use braid_db::{
        IssuedCredential, NewPendingPassword, PasswordAttempt, PasswordCompletion, PasswordFactor,
        PasswordProof, PasswordStart, PendingPasswordHash, PendingPasswordPresentation,
        SignInAttempt, SignInOutcome, WebSessionClient,
    };
    let source = "127.0.0.1".parse().unwrap();
    let id =
        braid_types::PendingPasswordId::from_timestamp(Timestamp::from_unix_micros(0), [2; 10])
            .unwrap();
    let digest = || PendingPasswordHash::from_bytes([3; 32]);
    let start = db
        .begin_password_sign_in(
            request(),
            PasswordProof {
                user: owner,
                auth_version: 1,
                attempt: PasswordAttempt::new(new_user(1).username, source),
                expires_at: Timestamp::from_unix_micros(i64::MAX),
            },
            NewPendingPassword {
                id,
                issued: IssuedCredential {
                    hash: digest(),
                    display_hint: [3; 4],
                },
            },
        )
        .await
        .unwrap();
    assert_eq!(start.value, PasswordStart::Pending);
    let result = db
        .complete_password_sign_in(
            request(),
            SignInAttempt::Prepared {
                proof: PasswordCompletion {
                    pending: PendingPasswordPresentation {
                        id,
                        hash: digest(),
                        source,
                    },
                    factor: PasswordFactor::PasswordOnly,
                },
                session: NewWebSession {
                    client: WebSessionClient::new("Second browser", source),
                    id: session(2),
                    hash: WebSessionHash::from_bytes([2; 32]),
                    display_hint: [2; 4],
                },
            },
        )
        .await
        .unwrap();
    assert!(matches!(result.value, SignInOutcome::Granted(_)));
}

#[test]
fn dst_expired_cursor_resumes_at_reported_head() {
    simulate(|rt| async move {
        let db = MemDb::new(rt.clone());
        let owner = claim(&db).await;
        let head = set_password(&db, owner).await;
        let reader = SubscriberId::new("internal").unwrap();
        db.advance_subscriber_cursor(&reader, None, head)
            .await
            .unwrap();
        db.prune_outbox(&[reader], NonZeroU64::MIN, PageLimit::new(10).unwrap())
            .await
            .unwrap();
        let live = Live::new(Wake::default());
        assert!(matches!(
            live.open(&db, id(10), owner, Cursor::After(Some(seq(head.get() + 1))))
                .await,
            Err(ErrorCode::InvalidRequest),
        ));
        let mut stream = live
            .open(&db, id(10), owner, Cursor::After(Some(seq(1))))
            .await
            .unwrap();
        let identity = || ready(Ok(Some(principal(owner))));
        assert_eq!(
            stream.next(&db, &rt, identity).await.unwrap(),
            Frame::Ready {
                id: id(10),
                baseline: Some(seq(1)),
            }
        );
        live.replace(owner, id(10), true).unwrap();
        assert_eq!(
            stream.next(&db, &rt, identity).await.unwrap(),
            Frame::Refetch { after: head }
        );
        let later = set_password(&db, owner).await;
        assert_eq!(
            stream.next(&db, &rt, identity).await.unwrap(),
            Frame::Change {
                user: owner,
                seq: later
            },
        );
    });
}

#[test]
fn dst_cancellation_does_not_skip_an_unverified_row_or_leak_slots() {
    simulate(|rt| async move {
        let db = MemDb::new(rt.clone());
        let owner = claim(&db).await;
        let live = Live::new(Wake::default());
        let mut tab = live.open(&db, id(10), owner, Cursor::Fresh).await.unwrap();
        let identity = || ready(Ok(Some(principal(owner))));
        tab.next(&db, &rt, identity).await.unwrap();
        live.replace(owner, id(10), true).unwrap();
        let committed = set_password(&db, owner).await;
        assert!(
            rt.timeout(
                Duration::from_millis(1),
                tab.next(&db, &rt, std::future::pending)
            )
            .await
            .is_err()
        );
        assert_eq!(
            tab.next(&db, &rt, identity).await.unwrap(),
            Frame::Change {
                user: owner,
                seq: committed,
            }
        );
        let mut tabs = Vec::new();
        for i in 1..Live::PER_USER {
            tabs.push(
                live.open(&db, id(10 + i as u8), owner, Cursor::Fresh)
                    .await
                    .unwrap(),
            );
        }
        assert!(matches!(
            live.open(&db, id(1), owner, Cursor::Fresh).await,
            Err(ErrorCode::RateLimited),
        ));
        drop(tab);
        assert!(live.open(&db, id(1), owner, Cursor::Fresh).await.is_ok());
    });
}

fn simulate<F: Future<Output = ()> + Send + 'static>(test: impl Fn(SimRuntime) -> F) {
    let seeds = std::env::var("BRAID_SEED")
        .map(|seed| vec![seed.parse().unwrap()])
        .unwrap_or_else(|_| vec![0, 1, 42, u64::MAX]);
    for seed in seeds {
        let mut sim = Simulation::new(seed);
        let rt = sim.runtime();
        rt.spawn_detached(test(rt.clone()));
        let done = (0..2_000)
            .map(|_| sim.step())
            .find(|step| matches!(step, Step::Complete | Step::Stalled));
        assert_eq!(done, Some(Step::Complete), "seed {seed}");
    }
}

fn id(n: u8) -> StreamId {
    RequestId::from_timestamp(Timestamp::from_unix_micros(0), [n; 10])
        .unwrap()
        .into()
}

fn seq(n: i64) -> OutboxSeq {
    OutboxSeq::new(n).unwrap()
}

fn user(n: u8) -> UserId {
    UserId::from_timestamp(Timestamp::from_unix_micros(0), [n; 10]).unwrap()
}

fn session(n: u8) -> WebSessionId {
    WebSessionId::from_timestamp(Timestamp::from_unix_micros(0), [n; 10]).unwrap()
}

fn request() -> Request {
    Request {
        id: RequestId::from_timestamp(Timestamp::from_unix_micros(0), [0; 10]).unwrap(),
    }
}

fn mutation(owner: UserId) -> Mutation {
    Mutation {
        request: request(),
        actor: Actor::User { user: owner },
    }
}

fn new_user(n: u8) -> NewUser {
    NewUser {
        id: user(n),
        username: LoginKey::new(&format!("user-{n}")).unwrap(),
        email: None,
        password: PasswordHash::from_phc("test".into()),
    }
}

fn hash() -> WebSessionHash {
    WebSessionHash::from_bytes([1; 32])
}

async fn claim(db: &impl Db) -> UserId {
    let token = || SetupTokenHash::from_bytes([2; 32]);
    db.rotate_setup_token(
        request(),
        braid_db::IssuedCredential {
            hash: token(),
            display_hint: [2; 4],
        },
    )
    .await
    .unwrap();
    db.create_first_admin(
        request(),
        token(),
        new_user(1),
        NewWebSession {
            client: braid_db::WebSessionClient::new("Browser", "127.0.0.1".parse().unwrap()),
            id: session(1),
            hash: hash(),
            display_hint: [1; 4],
        },
    )
    .await
    .unwrap();
    user(1)
}

async fn set_password(db: &impl Db, owner: UserId) -> OutboxSeq {
    let version = db
        .lookup_login(&new_user(1).username)
        .await
        .unwrap()
        .unwrap()
        .user
        .auth_version;
    db.set_password(
        mutation(owner),
        owner,
        version,
        PasswordHash::from_phc("test".into()),
    )
    .await
    .unwrap()
    .seq
}

fn principal(user: UserId) -> Principal {
    Principal {
        user,
        instance_admin: false,
    }
}
