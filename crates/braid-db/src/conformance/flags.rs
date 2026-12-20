use super::*;

/// Declared flags default until set. A caller holding a snapshot sees one
/// configuration even if another caller commits new settings.
pub async fn op_6_flag_snapshots<DB: Db>(
    rt: &impl Runtime,
    open: impl AsyncFnOnce(TestClock) -> DB,
) {
    let db = open(TestClock::new(rt)).await;
    let queue = Flag::Queue;
    assert_eq!(queue.spec().name, "queue");
    assert_eq!(queue.spec().owner, "queue");
    assert_eq!(queue.spec().removal_milestone, "M4");
    assert_eq!(Flag::from_name("queue"), Some(queue));
    assert_eq!(Flag::from_name("retired"), None);

    let initial = db.flag_snapshot().await.unwrap();
    assert!(!initial.enabled(queue));
    assert_eq!(initial.override_for(queue), None);

    // Storage and the audit log can contain names no longer in the registry.
    let retired = db
        .set_feature_flag(mutation(1), fixture_flag("retired"), None, true)
        .await
        .unwrap();
    assert_eq!(db.flag_snapshot().await.unwrap(), initial);

    let on = db
        .set_feature_flag(mutation(2), queue.into(), None, true)
        .await
        .unwrap();
    let enabled = db.flag_snapshot().await.unwrap();
    assert!(enabled.enabled(queue));
    assert!(!initial.enabled(queue));
    assert_eq!(
        enabled.override_for(queue),
        Some(Versioned {
            version: on.value,
            value: true,
        })
    );
    assert!(matches!(
        db.set_feature_flag(mutation(3), queue.into(), None, false)
            .await,
        Err(DbError::Conflict)
    ));
    assert_eq!(db.flag_snapshot().await.unwrap(), enabled);

    let off = db
        .set_feature_flag(mutation(4), queue.into(), Some(on.value), false)
        .await
        .unwrap();
    let disabled = db.flag_snapshot().await.unwrap();
    assert!(!disabled.enabled(queue));
    assert!(enabled.enabled(queue));
    assert_eq!(
        disabled.override_for(queue),
        Some(Versioned {
            version: off.value,
            value: false,
        })
    );

    let entries = [
        (retired, "retired", true),
        (on, "queue", true),
        (off, "queue", false),
    ];
    let audit = db.list_audit(page(None, 10)).await.unwrap();
    let outbox = db.read_outbox(page(None, 10)).await.unwrap();
    assert_eq!(audit.items.len(), entries.len());
    assert_eq!(outbox.items.len(), entries.len());
    for ((commit, name, enabled), (audit, event)) in entries
        .into_iter()
        .zip(audit.items.into_iter().zip(outbox.items))
    {
        let seq = commit.seq;
        let action = AuditAction::FeatureFlagChanged {
            name: name.into(),
            enabled,
            version: commit.value,
        };
        assert_eq!((audit.seq, audit.action), (seq, action.clone()));
        assert_eq!((event.seq, event.kind), (seq, OutboxKind::Change(action)));
    }
}
