//! Bounded, lossy fan-out for live notifications. Replays belong to the
//! durable source, not to this channel.

use std::num::NonZeroUsize;

pub use async_broadcast::RecvError;

/// Creates a broadcast channel with a shared bounded buffer.
pub fn channel<T: Clone>(capacity: NonZeroUsize) -> Sender<T> {
    let (mut send, receive) = async_broadcast::broadcast(capacity.get());
    send.set_overflow(true);
    Sender {
        inner: send,
        _keep_open: receive.deactivate(),
    }
}

/// A publisher. Slow receivers never block publishing. The last publisher
/// closes the channel, after which receivers can drain the retained buffer.
#[derive(Clone)]
pub struct Sender<T> {
    inner: async_broadcast::Sender<T>,
    // Keep subscriptions possible even after the last active receiver leaves.
    _keep_open: async_broadcast::InactiveReceiver<T>,
}

impl<T: Clone> Sender<T> {
    /// Publishes to current subscribers, evicting the oldest item if full.
    /// Returns `false` if there were no subscribers.
    pub fn publish(&self, value: T) -> bool {
        self.inner.try_broadcast(value).is_ok()
    }

    /// Adds a receiver for future publications, without replaying older ones.
    pub fn subscribe(&self) -> Receiver<T> {
        Receiver(self.inner.new_receiver())
    }
}

/// One subscription with its own read position.
pub struct Receiver<T>(async_broadcast::Receiver<T>);

impl<T: Clone> Receiver<T> {
    /// Receives a value, an overflow report with the count of skipped values,
    /// or closure after drain. An overflow advances to the oldest retained
    /// item so the caller can recover from the source or continue consuming.
    pub async fn recv(&mut self) -> Result<T, RecvError> {
        self.0.recv_direct().await
    }
}
