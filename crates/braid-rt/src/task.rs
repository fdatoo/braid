use crate::oneshot;
use std::{error::Error, fmt};

/// A scheduled task's result. Dropping the handle does not cancel the task.
#[must_use = "dropping the join handle detaches the task"]
pub struct JoinHandle<T>(oneshot::Receiver<T>);

impl<T> JoinHandle<T> {
    /// Waits for the task to return. If it is dropped before returning (for
    /// example during executor shutdown), returns `JoinError`.
    pub async fn join(self) -> Result<T, JoinError> {
        self.0.await.map_err(|_| JoinError)
    }
}

/// The runtime discarded a task without a result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JoinError;

impl fmt::Display for JoinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("task ended without returning a result")
    }
}

impl Error for JoinError {}

pub(crate) fn with_join<T: Send>(
    task: impl Future<Output = T> + Send,
) -> (impl Future<Output = ()> + Send, JoinHandle<T>) {
    let (send, receive) = oneshot::channel();
    (
        async move {
            let _ = send.send(task.await);
        },
        JoinHandle(receive),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        future::ready,
        pin::pin,
        sync::atomic::{AtomicBool, Ordering},
        task::{Context, Poll, Waker},
    };

    #[test]
    fn join_waits_for_result_or_reports_lost_task() {
        let mut cx = Context::from_waker(Waker::noop());
        let (task, handle) = with_join(ready(42));
        let mut join = pin!(handle.join());
        assert!(join.as_mut().poll(&mut cx).is_pending());
        assert_eq!(pin!(task).poll(&mut cx), Poll::Ready(()));
        assert_eq!(join.poll(&mut cx), Poll::Ready(Ok(42)));

        let (task, handle) = with_join(ready(42));
        drop(task);
        assert_eq!(
            pin!(handle.join()).poll(&mut cx),
            Poll::Ready(Err(JoinError))
        );
    }

    #[test]
    fn dropped_join_handle_does_not_cancel_work() {
        let finished = AtomicBool::new(false);
        let (task, handle) = with_join(async { finished.store(true, Ordering::Relaxed) });
        drop(handle);
        let mut cx = Context::from_waker(Waker::noop());
        assert_eq!(pin!(task).poll(&mut cx), Poll::Ready(()));
        assert!(finished.load(Ordering::Relaxed));
    }
}
