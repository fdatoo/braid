use crate::SimRuntime;
use braid_rt::Duration;
use std::{
    collections::BTreeMap,
    pin::Pin,
    task::{Context, Poll, Waker},
};

pub(crate) type Deadline = (Duration, u64);

pub(crate) enum Alarm {
    Sleep(Waker),
    Packet { pipe: u64, bytes: Vec<u8> },
}

#[derive(Default)]
pub(crate) struct Alarms {
    next: u64,
    entries: BTreeMap<Deadline, Alarm>,
}

impl Alarms {
    pub fn insert(&mut self, at: Duration, event: Alarm) -> Deadline {
        let key = (at, self.next);
        self.next += 1;
        self.entries.insert(key, event);
        key
    }

    pub fn remove(&mut self, key: Deadline) {
        self.entries.remove(&key);
    }

    pub fn next(&self) -> Option<Duration> {
        self.entries.first_key_value().map(|(key, _)| key.0)
    }

    pub fn pop_due(&mut self, now: Duration) -> Option<(Deadline, Alarm)> {
        if self.next()? <= now {
            self.entries.pop_first()
        } else {
            None
        }
    }
}

pub(crate) struct Sleep {
    rt: SimRuntime,
    duration: Duration,
    deadline: Option<Deadline>,
}

impl Sleep {
    pub fn new(rt: SimRuntime, duration: Duration) -> Self {
        Self {
            rt,
            duration,
            deadline: None,
        }
    }
}

impl Future for Sleep {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let Self {
            rt,
            duration,
            deadline,
        } = self.get_mut();
        rt.access(|state| {
            if duration.is_zero() {
                return Poll::Ready(());
            }
            let alarms = &mut state.process.alarms;
            if let Some(key) = *deadline {
                if state.now >= key.0 {
                    alarms.remove(key);
                    *deadline = None;
                    return Poll::Ready(());
                }
                if let Some(Alarm::Sleep(waker)) = alarms.entries.get_mut(&key) {
                    waker.clone_from(cx.waker());
                }
            } else {
                let at = state.now.saturating_add(*duration);
                if at == state.now {
                    return Poll::Ready(());
                }
                *deadline = Some(alarms.insert(at, Alarm::Sleep(cx.waker().clone())));
            }
            Poll::Pending
        })
        .unwrap_or(Poll::Ready(()))
    }
}

impl Drop for Sleep {
    fn drop(&mut self) {
        if let Some(key) = self.deadline {
            self.rt.access(|state| state.process.alarms.remove(key));
        }
    }
}
