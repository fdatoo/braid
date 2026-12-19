use braid_types::Timestamp;
use std::{error::Error, fmt, future::poll_fn, pin::pin, task::Poll};

/// Wall and monotonic time supplied by a runtime.
pub trait Clock: Send + Sync {
    /// Current Unix time as an integer microsecond timestamp. It may jump
    /// forwards or backwards and must not be used to measure elapsed time.
    fn now(&self) -> Timestamp;

    /// Nondecreasing microseconds since an arbitrary origin shared by clones
    /// of this clock. For elapsed work budgets, not persistence or transport.
    fn monotonic_micros(&self) -> u64;
}

/// Work did not complete before its timeout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Elapsed;

impl fmt::Display for Elapsed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("deadline elapsed")
    }
}

impl Error for Elapsed {}

pub(crate) async fn race<T>(
    timer: impl Future<Output = ()>,
    work: impl Future<Output = T>,
) -> Result<T, Elapsed> {
    let mut timer = pin!(timer);
    let mut work = pin!(work);
    poll_fn(|cx| {
        if timer.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err(Elapsed));
        }
        work.as_mut().poll(cx).map(Ok)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::Cell,
        future::{pending, ready},
        task::{Context, Waker},
    };

    #[test]
    fn deadline_wins_tie_without_polling_work() {
        let mut cx = Context::from_waker(Waker::noop());
        let work = poll_fn(|_| -> Poll<()> { panic!("expired work was polled") });
        assert_eq!(
            pin!(race(ready(()), work)).poll(&mut cx),
            Poll::Ready(Err(Elapsed))
        );
        assert_eq!(
            pin!(race(pending(), ready(42))).poll(&mut cx),
            Poll::Ready(Ok(42))
        );
    }

    #[test]
    fn expiring_drops_pending_work() {
        struct OnDrop<'a>(&'a Cell<bool>);
        impl Drop for OnDrop<'_> {
            fn drop(&mut self) {
                self.0.set(true);
            }
        }

        let expired = Cell::new(false);
        let dropped = Cell::new(false);
        let guard = OnDrop(&dropped);
        let mut timeout = pin!(race(
            poll_fn(|_| if expired.get() {
                Poll::Ready(())
            } else {
                Poll::Pending
            }),
            async move {
                pending::<()>().await;
                drop(guard);
            }
        ));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(timeout.as_mut().poll(&mut cx).is_pending());
        assert!(!dropped.get());
        expired.set(true);
        assert_eq!(timeout.poll(&mut cx), Poll::Ready(Err(Elapsed)));
        assert!(dropped.get());
    }
}
