//! Executable checks of backend-independent parts of the database contract.

use braid_db::{
    AuditAction, AuditEntry, AuditResult, DbError, LoginKey, OutboxSeq, PageLimit, PasswordAttempt,
    PasswordStatus, PasswordThrottle, Request, VerifiedTotpStep, WebSession, WebSessionClient,
};
use braid_types::{Actor, BraidComponent, RequestId, Timestamp, UserId, WebSessionId};

fn time(seconds: i64) -> Timestamp {
    Timestamp::from_unix_micros(seconds * 1_000_000)
}

#[test]
fn login_buckets_use_the_normalized_login_and_canonical_address() {
    let attempt = |login: &str, address: &str| {
        PasswordAttempt::new(LoginKey::new(login).unwrap(), address.parse().unwrap())
    };
    let first = attempt("  Alice@EXAMPLE.org ", "192.0.2.1");
    assert_eq!(first, attempt("alice@example.org", "::ffff:192.0.2.1"));
    assert_ne!(first, attempt("alice@example.org", "192.0.2.2"));
    assert_ne!(first, attempt("bob@example.org", "192.0.2.1"));
    assert!(LoginKey::new("  ").is_none());
}

#[test]
fn fifth_failure_pauses_without_extension_until_exact_deadline() {
    let mut throttle = PasswordThrottle::default();
    for remaining in [4, 3, 2, 1] {
        throttle = throttle.after_failure(time(100)).unwrap();
        assert_eq!(
            throttle.status(time(100)),
            PasswordStatus::Ready { remaining }
        );
    }
    throttle = throttle.after_failure(time(123)).unwrap();
    assert_eq!(
        throttle.status(time(124)),
        PasswordStatus::Paused { until: time(1023) }
    );
    assert!(matches!(
        throttle.after_failure(time(1022)),
        Err(DbError::PasswordPaused { until }) if until == time(1023)
    ));
    assert_eq!(
        throttle.status(time(1023)),
        PasswordStatus::Ready { remaining: 5 }
    );
    assert_eq!(
        throttle
            .after_failure(time(1023))
            .unwrap()
            .status(time(1023)),
        PasswordStatus::Ready { remaining: 4 },
    );
}

#[test]
fn storage_keys_and_page_sizes_have_checked_bounds() {
    assert!(PageLimit::new(0).is_none());
    assert!(PageLimit::new(PageLimit::MAX + 1).is_none());
    assert_eq!(
        PageLimit::new(PageLimit::MAX).unwrap().get(),
        PageLimit::MAX
    );
    assert!(OutboxSeq::new(-1).is_none());
    assert!(OutboxSeq::new(0).is_none());
    assert_eq!(OutboxSeq::new(1).unwrap().get(), 1);
}

#[test]
fn web_session_grants_share_one_thirty_day_expiry() {
    let now = time(100);
    let id = WebSessionId::from_timestamp(now, [0; 10]).unwrap();
    let client = WebSessionClient::new("Test browser", "192.0.2.10".parse().unwrap());
    let session = WebSession::for_grant(id, now, [4; 4], client).unwrap();
    assert_eq!(session.display_hint, [4; 4]);
    assert_eq!(session.created_at, now);
    assert_eq!(session.expires_at, time(2_592_100));
    assert!(matches!(
        WebSession::expiry_for_grant(Timestamp::from_unix_micros(i64::MAX)),
        Err(DbError::InvalidInput),
    ));
}

#[test]
fn web_session_device_description_is_bounded_utf8() {
    let input = format!("\u{001b}{}🦀extra", "x".repeat(254));
    let client = WebSessionClient::new(&input, "::ffff:192.0.2.1".parse().unwrap());
    assert_eq!(client.device_description(), "x".repeat(254));
    assert_eq!(client.ip_address(), std::net::Ipv4Addr::new(192, 0, 2, 1));
}

#[test]
fn totp_window_is_half_open_at_operation_time() {
    let proof = VerifiedTotpStep {
        step: 4,
        valid_from: time(120),
        expires_at: time(150),
    };
    assert!(!proof.is_valid_at(time(119)));
    assert!(proof.is_valid_at(time(120)));
    assert!(proof.is_valid_at(time(149)));
    assert!(!proof.is_valid_at(time(150)));
}

#[test]
fn ci_10_system_audit_actor_is_distinct_from_target_user() {
    let user = UserId::from_timestamp(time(100), [0; 10]).unwrap();
    let request = Request {
        id: RequestId::from_timestamp(time(100), [0; 10]).unwrap(),
    };
    let action = AuditAction::UserDisabled(user);
    let actor = Actor::Braid {
        component: BraidComponent::Settings,
    };
    let entry = AuditEntry {
        seq: OutboxSeq::new(1).unwrap(),
        request,
        recorded_at: time(101),
        actor: actor.clone(),
        action: action.clone(),
        result: AuditResult::Applied,
    };
    assert_eq!(entry.actor, actor);
    assert_eq!(entry.action, action);
    assert_eq!(entry.principal(), None);
    let from_user = AuditEntry {
        actor: Actor::User { user },
        ..entry
    };
    assert_eq!(from_user.principal(), Some(user));
}
