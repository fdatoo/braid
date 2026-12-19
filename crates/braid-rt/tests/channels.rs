//! Channel contracts under explicit polling, without any executor.

use braid_rt::{broadcast, mpsc, oneshot};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::{
    num::NonZeroUsize,
    task::{Context, Poll, Wake, Waker},
};

#[derive(Default)]
struct Signal(AtomicUsize);

impl Wake for Signal {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

#[test]
fn mpsc_bound_is_shared_across_senders_and_wakes_on_capacity() {
    let (sender, mut receiver) = mpsc::channel(NonZeroUsize::MIN);
    let other = sender.clone();
    sender.try_send("first").unwrap();
    assert!(matches!(
        other.try_send("second"),
        Err(mpsc::TrySendError::Full("second"))
    ));

    let signal = Arc::new(Signal::default());
    let waker = Waker::from(signal.clone());
    let mut cx = Context::from_waker(&waker);
    let mut pending = std::pin::pin!(other.send("second"));
    assert!(pending.as_mut().poll(&mut cx).is_pending());
    assert_eq!(receiver.try_recv(), Ok("first"));
    assert_ne!(signal.0.load(Ordering::Relaxed), 0);
    assert_eq!(pending.poll(&mut cx), Poll::Ready(Ok(())));

    receiver.close();
    assert!(matches!(
        sender.try_send("third"),
        Err(mpsc::TrySendError::Closed("third"))
    ));
    assert_eq!(receiver.try_recv(), Ok("second"));
    assert_eq!(receiver.try_recv(), Err(mpsc::TryRecvError::Closed));
}

#[test]
fn mpsc_pending_send_can_be_cancelled_without_publishing() {
    let (sender, mut receiver) = mpsc::channel(NonZeroUsize::MIN);
    sender.try_send(1).unwrap();
    let mut cx = Context::from_waker(Waker::noop());
    {
        let mut pending = std::pin::pin!(sender.send(2));
        assert!(pending.as_mut().poll(&mut cx).is_pending());
    }
    assert_eq!(receiver.try_recv(), Ok(1));
    assert_eq!(receiver.try_recv(), Err(mpsc::TryRecvError::Empty));
    drop(sender);
    assert_eq!(
        std::pin::pin!(receiver.recv()).poll(&mut cx),
        Poll::Ready(None)
    );
}

#[test]
fn oneshot_delivers_once_and_distinguishes_sender_drop() {
    let mut cx = Context::from_waker(Waker::noop());
    let (sender, reply) = oneshot::channel();
    let mut reply = std::pin::pin!(reply);
    assert!(reply.as_mut().poll(&mut cx).is_pending());
    sender.send(42).unwrap();
    assert_eq!(reply.poll(&mut cx), Poll::Ready(Ok(42)));

    let (sender, reply) = oneshot::channel::<()>();
    drop(sender);
    assert!(matches!(
        std::pin::pin!(reply).poll(&mut cx),
        Poll::Ready(Err(_))
    ));
}

#[test]
fn dropping_mpsc_receiver_releases_queued_replies_while_senders_live() {
    let (sender, receiver) = mpsc::channel(NonZeroUsize::MIN);
    let (reply, done) = oneshot::channel::<()>();
    sender.try_send(reply).unwrap();
    drop(receiver);
    let mut cx = Context::from_waker(Waker::noop());
    assert!(matches!(
        std::pin::pin!(done).poll(&mut cx),
        Poll::Ready(Err(_))
    ));
    let (reply, _) = oneshot::channel::<()>();
    assert!(matches!(
        sender.try_send(reply),
        Err(mpsc::TrySendError::Closed(_))
    ));
}

#[test]
fn broadcast_reports_skipped_messages_without_blocking_fast_consumers() {
    let sender = broadcast::channel(NonZeroUsize::MIN);
    let mut slow = sender.subscribe();
    let mut fast = sender.subscribe();
    let mut cx = Context::from_waker(Waker::noop());

    for value in [1, 2, 3] {
        assert!(sender.publish(value));
        assert_eq!(
            std::pin::pin!(fast.recv()).poll(&mut cx),
            Poll::Ready(Ok(value))
        );
    }
    drop(sender);
    assert_eq!(
        std::pin::pin!(slow.recv()).poll(&mut cx),
        Poll::Ready(Err(broadcast::RecvError::Overflowed(2)))
    );
    assert_eq!(
        std::pin::pin!(slow.recv()).poll(&mut cx),
        Poll::Ready(Ok(3))
    );
    assert_eq!(
        std::pin::pin!(slow.recv()).poll(&mut cx),
        Poll::Ready(Err(broadcast::RecvError::Closed))
    );
}

#[test]
fn broadcast_subscriptions_start_at_the_tail_even_after_a_gap() {
    let sender = broadcast::channel(NonZeroUsize::MIN);
    let old = sender.subscribe();
    assert!(sender.publish(1));
    let mut late = sender.subscribe();
    let mut cx = Context::from_waker(Waker::noop());
    assert!(std::pin::pin!(late.recv()).poll(&mut cx).is_pending());
    drop(late);
    drop(old);
    assert!(!sender.publish(2));

    let mut new = sender.subscribe();
    let mut next = std::pin::pin!(new.recv());
    assert!(next.as_mut().poll(&mut cx).is_pending());
    assert!(sender.publish(3));
    assert_eq!(next.poll(&mut cx), Poll::Ready(Ok(3)));
}
