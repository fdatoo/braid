//! Durable delivery for internal subscribers. The outbox is authoritative;
//! wake signals only shorten the wait before reading it again.

pub mod live;

use braid_db::{
    Committed, Db, DbError, OutboxEvent, OutboxSeq, PageLimit, PageRequest, SubscriberId,
};
use braid_rt::{Duration, Runtime, broadcast};
use std::{error::Error, fmt, num::NonZeroUsize};

/// Process-local wake signals for one instance's outbox.
#[derive(Clone)]
pub struct Wake(broadcast::Sender<()>);

impl Default for Wake {
    fn default() -> Self {
        Self(broadcast::channel(NonZeroUsize::MIN))
    }
}

impl Wake {
    /// Awaits a domain write and wakes subscribers only on confirmed commit.
    /// A cancelled caller or an unknown result may miss this signal. The
    /// durable log and the subscriber's periodic poll cover both cases.
    pub async fn after_commit<T>(
        &self,
        write: impl Future<Output = Result<Committed<T>, DbError>>,
    ) -> Result<Committed<T>, DbError> {
        let committed = write.await?;
        self.0.publish(());
        Ok(committed)
    }

    /// Installs a receiver before the first read. Use one running consumer per
    /// stable `id`; reusing it on restart resumes the same durable cursor.
    pub fn subscribe(&self, id: SubscriberId, batch: PageLimit) -> Subscription {
        Subscription {
            id,
            batch,
            wake: self.0.subscribe(),
        }
    }
}

/// One internal handler's ordered subscription.
pub struct Subscription {
    id: SubscriberId,
    batch: PageLimit,
    wake: broadcast::Receiver<()>,
}

impl Subscription {
    /// Handles one batch in sequence order and checkpoints its last row in a
    /// separate transaction. Returns whether any rows were handled.
    ///
    /// A handler must finish its durable effect before reporting success and
    /// tolerate repetitions keyed by `OutboxEvent::seq`. Failure or cancellation
    /// before the checkpoint can replay the whole batch. On an unknown
    /// checkpoint result, the next attempt re-reads the durable cursor.
    /// An expired cursor is returned as an error rather than skipping history.
    pub async fn deliver_batch<E, F>(
        &mut self,
        db: &impl Db,
        mut handle: impl FnMut(OutboxEvent) -> F,
    ) -> Result<bool, DeliveryError<E>>
    where
        F: Future<Output = Result<(), E>>,
    {
        let after = db
            .subscriber_cursor(&self.id)
            .await
            .map_err(DeliveryError::Database)?;
        let page = db
            .read_outbox(PageRequest {
                after,
                limit: self.batch,
            })
            .await
            .map_err(DeliveryError::Database)?;
        let Some(through) = page.items.last().map(|event| event.seq) else {
            return Ok(false);
        };
        for event in page.items {
            let seq = event.seq;
            handle(event)
                .await
                .map_err(|source| DeliveryError::Handler { seq, source })?;
        }
        db.advance_subscriber_cursor(&self.id, after, through)
            .await
            .map_err(DeliveryError::Database)?;
        Ok(true)
    }

    /// Drains on startup and on wake or periodic poll. Returns on a delivery
    /// error so the owner can report it and decide whether to retry or rebuild.
    /// The owner may cancel the future to stop; a partially processed batch
    /// is replayable. A zero poll interval is rejected to prevent a busy loop.
    pub async fn run<E, F>(
        &mut self,
        db: &impl Db,
        runtime: &impl Runtime,
        poll_every: Duration,
        mut handle: impl FnMut(OutboxEvent) -> F,
    ) -> Result<(), DeliveryError<E>>
    where
        F: Future<Output = Result<(), E>> + Send,
    {
        if poll_every.is_zero() {
            return Err(DeliveryError::InvalidPollInterval);
        }
        loop {
            if self.deliver_batch(db, &mut handle).await? {
                continue;
            }
            if let Ok(Err(broadcast::RecvError::Closed)) =
                runtime.timeout(poll_every, self.wake.recv()).await
            {
                runtime.sleep(poll_every).await;
            }
        }
    }
}

/// The reason a subscription stopped without completing its current batch.
#[derive(Debug)]
pub enum DeliveryError<E> {
    /// The fallback poll interval was zero.
    InvalidPollInterval,
    /// Failed to load or acknowledge the batch.
    Database(DbError),
    /// The handler did not complete an event.
    Handler {
        /// Position at which handling stopped.
        seq: OutboxSeq,
        /// Handler-provided diagnostic.
        source: E,
    },
}

impl<E: fmt::Display> fmt::Display for DeliveryError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPollInterval => f.write_str("outbox poll interval must be positive"),
            Self::Database(err) => write!(f, "outbox storage: {err}"),
            Self::Handler { seq, source } => write!(f, "outbox event {}: {source}", seq.get()),
        }
    }
}

impl<E: Error + 'static> Error for DeliveryError<E> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::InvalidPollInterval => None,
            Self::Database(err) => Some(err),
            Self::Handler { source, .. } => Some(source),
        }
    }
}
