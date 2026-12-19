use crate::{Check, Violation};
use braid_db::{OutboxEvent, OutboxSeq};
use braid_types::UserId;
use std::collections::{BTreeMap, BTreeSet};

/// Fault applied once at the next message send. Arming again replaces an
/// unconsumed fault. The transport is outside the restarted process.
#[derive(Clone, Copy, Debug)]
pub enum MessageFault {
    /// Record the message as explicitly dropped instead of delivering it.
    Drop,
    /// Deliver the message twice.
    Duplicate,
    /// Hold the message for this many driver steps, independently of wall time.
    Delay(u8),
    /// Hold the message behind the next send. Release at drain idle if it has no successor.
    Reorder,
}

#[derive(Default)]
pub(crate) struct Transport {
    next: Option<MessageFault>,
    tick: u64,
    delayed: BTreeMap<u64, Vec<OutboxEvent>>,
    held: Option<OutboxEvent>,
    arrivals: Vec<OutboxEvent>,
    pub bad_send: Option<Violation>,
    pub dropped: Vec<OutboxSeq>,
}

impl Transport {
    pub fn step(&mut self) {
        self.tick += 1;
        if let Some(due) = self.delayed.remove(&self.tick) {
            self.arrivals.extend(due);
        }
    }

    pub fn arm(&mut self, fault: MessageFault) {
        self.next = Some(fault);
    }

    pub fn send(&mut self, event: OutboxEvent) {
        let prior = self.held.take();
        match self.next.take() {
            Some(MessageFault::Drop) => self.dropped.push(event.seq),
            Some(MessageFault::Duplicate) => self.arrivals.extend([event.clone(), event]),
            Some(MessageFault::Delay(steps)) if steps > 0 => {
                self.delayed
                    .entry(self.tick + u64::from(steps))
                    .or_default()
                    .push(event);
            }
            Some(MessageFault::Reorder) => self.held = Some(event),
            None | Some(MessageFault::Delay(_)) => self.arrivals.push(event),
        }
        self.arrivals.extend(prior);
    }

    pub fn take_arrivals(&mut self) -> Vec<OutboxEvent> {
        std::mem::take(&mut self.arrivals)
    }

    /// Called when the runtime has no work. A queued arrival can wake a
    /// sender that overtakes the held tail, so only flush the tail once the
    /// other messages have been processed.
    pub fn settle_at_idle(&mut self) -> bool {
        if !self.delayed.is_empty() || !self.arrivals.is_empty() {
            return false;
        }
        self.arrivals.extend(self.held.take());
        self.arrivals.is_empty()
    }
}

#[derive(Default)]
pub(crate) struct Responses {
    private: BTreeSet<(UserId, &'static str, Vec<u8>)>,
    leak: Option<Violation>,
}

impl Responses {
    pub fn register(&mut self, owner: UserId, label: &'static str, marker: &[u8]) {
        assert!(!marker.is_empty(), "response canary must not be empty");
        self.private.insert((owner, label, marker.to_vec()));
    }

    pub fn observe(&mut self, viewer: Option<UserId>, response: &[u8]) {
        if self.leak.is_some() {
            return;
        }
        for (owner, label, bytes) in &self.private {
            if Some(*owner) != viewer && response.windows(bytes.len()).any(|window| window == bytes)
            {
                self.leak = Some(Violation::new(
                    "response-isolation",
                    format!("{viewer:?} received {label} owned by {owner}"),
                ));
                break;
            }
        }
    }

    pub fn check(&self) -> Check {
        self.leak.clone().map_or(Ok(()), Err)
    }
}
