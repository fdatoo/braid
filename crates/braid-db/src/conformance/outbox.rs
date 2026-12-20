use super::*;
use std::num::NonZeroU64;

/// Checks dense positions across successful and rejected writes, exclusive
/// replay, and retention with multiple durable subscribers.
pub async fn outbox_delivery_storage<D: Db>(rt: &impl Runtime, open: impl AsyncFn(TestClock) -> D) {
    let db = open(TestClock::new(rt)).await;
    let fast = SubscriberId::new("fast").unwrap();
    let slow = SubscriberId::new("slow").unwrap();
    let required = [fast.clone(), slow.clone()];
    let window = NonZeroU64::new(2).unwrap();
    let one = PageLimit::new(1).unwrap();
    let ten = PageLimit::new(10).unwrap();

    assert_eq!(db.outbox_head().await.unwrap(), None);
    assert!(outbox_since(&db, None).await.is_empty());
    assert_eq!(db.append_outbox(mutation(1)).await.unwrap().seq, seq(1));
    assert_eq!(
        db.set_feature_flag(mutation(2), Flag::Queue.into(), None, true)
            .await
            .unwrap()
            .seq,
        seq(2)
    );
    assert!(matches!(
        db.set_feature_flag(mutation(3), Flag::Queue.into(), None, false)
            .await,
        Err(DbError::Conflict)
    ));
    for position in 3..=6 {
        assert_eq!(
            db.append_outbox(mutation(position as u64 + 1))
                .await
                .unwrap()
                .seq,
            seq(position)
        );
    }
    assert_eq!(db.outbox_head().await.unwrap(), Some(seq(6)));
    let first = db.read_outbox(page(None, 2)).await.unwrap();
    assert_eq!(first.next, Some(seq(2)));
    let tail = outbox_since(&db, first.next).await;
    assert_eq!(
        tail.iter().map(|event| event.seq).collect::<Vec<_>>(),
        (3..=6).map(seq).collect::<Vec<_>>()
    );
    assert!(
        db.read_outbox(page(Some(seq(6)), 2))
            .await
            .unwrap()
            .items
            .is_empty()
    );
    assert!(matches!(
        db.read_outbox(page(Some(seq(7)), 2)).await,
        Err(DbError::InvalidCursor)
    ));

    db.advance_subscriber_cursor(&fast, None, seq(6))
        .await
        .unwrap();
    assert_eq!(db.prune_outbox(&required, window, ten).await.unwrap(), None);
    assert_eq!(db.outbox_head().await.unwrap(), Some(seq(6)));
    db.advance_subscriber_cursor(&slow, None, seq(2))
        .await
        .unwrap();
    // The durable slow cursor still protects rows even if absent from the roster.
    assert_eq!(
        db.prune_outbox(&[fast], window, one).await.unwrap(),
        Some(seq(1))
    );
    assert_eq!(
        db.prune_outbox(&required, window, ten).await.unwrap(),
        Some(seq(2))
    );
    assert_eq!(db.prune_outbox(&required, window, ten).await.unwrap(), None);
    assert_eq!(outbox_since(&db, Some(seq(2))).await, tail);
    assert!(matches!(
        db.read_outbox(page(Some(seq(1)), 1)).await,
        Err(DbError::CursorExpired { resume_after }) if resume_after == seq(6)
    ));

    db.advance_subscriber_cursor(&slow, Some(seq(2)), seq(6))
        .await
        .unwrap();
    assert_eq!(
        db.prune_outbox(&required, window, ten).await.unwrap(),
        Some(seq(4))
    );
    assert_eq!(outbox_since(&db, Some(seq(4))).await, tail[2..]);
    let audit = audit_since(&db, None).await;
    assert_eq!(audit.len(), 1);
    assert_eq!(audit[0].seq, seq(2));
    assert_eq!(db.append_outbox(mutation(8)).await.unwrap().seq, seq(7));
}
