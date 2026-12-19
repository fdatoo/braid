//! Replay evidence for the available production shell, not sign-in acceptance.

use braid_db::{AuditAction, OutboxKind};
use braid_sim::shell;

#[test]
fn production_health_and_session_workload_replays_with_two_grants() {
    for seed in [0, 1, 42, u64::MAX] {
        let report = shell::replay(seed).unwrap();
        assert_eq!(report, shell::replay(seed).unwrap());
        let [rotation, claim, provision, pending, grant] = report.received_events() else {
            panic!("the five fixture transactions must be observed");
        };
        assert_eq!(
            rotation.kind,
            OutboxKind::Change(AuditAction::SetupTokenRotated)
        );
        let OutboxKind::Change(AuditAction::InstanceClaimed(admin)) = claim.kind else {
            panic!("missing admin fixture");
        };
        let OutboxKind::Change(AuditAction::UserCreated(member)) = provision.kind else {
            panic!("missing member fixture");
        };
        assert_ne!(admin, member);
        assert_eq!(
            pending.kind,
            OutboxKind::Change(AuditAction::PasswordAccepted(member))
        );
        assert!(matches!(
            grant.kind,
            OutboxKind::Change(AuditAction::SignedIn(owner, _)) if owner == member
        ));
        assert!(report.dropped().is_empty());
        assert_ne!(report, shell::replay(seed ^ 1).unwrap());
    }
}
