//! Bounded FIFO channels for multiple producers and one consumer.

use std::num::NonZeroUsize;

pub use async_channel::{SendError, TryRecvError, TrySendError};

/// Creates a channel with one shared capacity, regardless of sender count.
pub fn channel<T>(capacity: NonZeroUsize) -> (Sender<T>, Receiver<T>) {
    let (send, receive) = async_channel::bounded(capacity.get());
    (Sender(send), Receiver(receive))
}

/// A producer. The channel closes when all producers are dropped.
pub struct Sender<T>(async_channel::Sender<T>);

impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T> Sender<T> {
    /// Waits for space or returns the value on closure. Dropping a pending
    /// send drops its value without enqueueing it.
    pub async fn send(&self, value: T) -> Result<(), SendError<T>> {
        self.0.send(value).await
    }

    /// Enqueues without waiting, or returns the value if full or closed.
    pub fn try_send(&self, value: T) -> Result<(), TrySendError<T>> {
        self.0.try_send(value)
    }
}

/// The sole consumer. Dropping it closes the channel and discards the queue.
pub struct Receiver<T>(async_channel::Receiver<T>);

impl<T> Receiver<T> {
    /// Takes the next value or returns `None` after closure and drain.
    /// Dropping a pending receive does not consume a value.
    pub async fn recv(&mut self) -> Option<T> {
        self.0.recv().await.ok()
    }

    /// Waits for the next value or for closure after draining the queue.
    /// Only call on a dedicated blocking thread, never on an executor.
    pub fn recv_blocking(&mut self) -> Option<T> {
        self.0.recv_blocking().ok()
    }

    /// Takes the next value without waiting, distinguishing empty from closed.
    pub fn try_recv(&mut self) -> Result<T, TryRecvError> {
        self.0.try_recv()
    }

    /// Rejects new sends while allowing queued values to be drained.
    pub fn close(&mut self) {
        self.0.close();
    }
}

impl<T> Drop for Receiver<T> {
    fn drop(&mut self) {
        self.close();
        // Senders may outlive the consumer. Release queued payloads, including
        // reply handles, without waiting for the last producer to go away.
        while self.try_recv().is_ok() {}
    }
}
