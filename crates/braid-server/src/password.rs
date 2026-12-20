use braid_api::{
    PasswordStarter,
    identity::{
        PasswordOutcome, PasswordRequest, PasswordSignIn, PasswordSignInBody, PasswordSignInError,
        PasswordVerification, PasswordVerifier,
    },
};
use braid_db::Db;
use braid_rt::{Runtime, mpsc, oneshot};
use std::{io, num::NonZeroUsize, pin::Pin, sync::Arc, thread};

#[cfg(test)]
mod tests;

/// The live password sign-in service for one instance.
///
/// Construct once during startup and share across requests. This keeps the
/// prehash limits, admission lease and worker tied to the same database and
/// runtime clock. Dropping the service does not cancel admitted attempts.
pub struct PasswordService<D, R> {
    db: Arc<D>,
    runtime: R,
    sign_in: PasswordSignIn,
    verifier: Arc<PasswordWorker>,
}

impl<D: Db + 'static, R: Runtime> PasswordStarter for PasswordService<D, R> {
    fn start(
        &self,
        request: PasswordRequest,
        body: PasswordSignInBody,
    ) -> Pin<Box<dyn Future<Output = Result<PasswordOutcome, PasswordSignInError>> + Send + '_>>
    {
        Box::pin(Self::start(self, request, body))
    }

    fn drain(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(self.sign_in.drain())
    }
}

impl<D: Db + 'static, R: Runtime> PasswordService<D, R> {
    /// Starts the dedicated blocking worker. Returns the OS error if it
    /// cannot create the thread.
    pub fn new(db: Arc<D>, runtime: R) -> io::Result<Self> {
        let (verifier, inbox) = PasswordWorker::channel();
        // The final sender closes the inbox. The worker drains accepted jobs
        // and exits without blocking the executor on a thread join.
        drop(PasswordWorker::spawn(inbox)?);
        Ok(Self {
            db,
            runtime,
            sign_in: PasswordSignIn::default(),
            verifier: Arc::new(verifier),
        })
    }

    /// Submits an already-authorized `LoginPassword` request to the shared
    /// sign-in shell. An accepted password returns only a pending proof.
    pub async fn start(
        &self,
        request: PasswordRequest,
        body: PasswordSignInBody,
    ) -> Result<PasswordOutcome, PasswordSignInError> {
        self.sign_in
            .start(
                Arc::clone(&self.db),
                &self.runtime,
                Arc::clone(&self.verifier),
                request,
                body,
            )
            .await
    }
}

struct Job {
    verification: PasswordVerification,
    reply: oneshot::Sender<bool>,
}

impl Job {
    fn run(self) {
        // Keep the owned job, including its admission lease, on this
        // thread even when the task awaiting the result goes away.
        let matches = self.verification.run();
        let _ = self.reply.send(matches);
    }
}

struct PasswordWorker {
    jobs: mpsc::Sender<Job>,
}

impl PasswordWorker {
    fn channel() -> (Self, mpsc::Receiver<Job>) {
        let (jobs, inbox) = mpsc::channel(NonZeroUsize::MIN);
        (Self { jobs }, inbox)
    }

    fn spawn(mut inbox: mpsc::Receiver<Job>) -> io::Result<thread::JoinHandle<()>> {
        thread::Builder::new()
            .name("braid-password".into())
            .spawn(move || {
                while let Some(job) = inbox.recv_blocking() {
                    job.run();
                }
            })
    }
}

impl PasswordVerifier for PasswordWorker {
    async fn verify(&self, verification: PasswordVerification) -> io::Result<bool> {
        let (reply, result) = oneshot::channel();
        // The shell admits only one attempt at a time. The bounded inbox
        // still rejects excess work rather than retaining waiting producers.
        self.jobs
            .try_send(Job {
                verification,
                reply,
            })
            .map_err(|error| match error {
                mpsc::TrySendError::Full(_) => {
                    io::Error::new(io::ErrorKind::WouldBlock, "password worker inbox is full")
                }
                mpsc::TrySendError::Closed(_) => {
                    io::Error::new(io::ErrorKind::BrokenPipe, "password worker inbox is closed")
                }
            })?;
        result
            .await
            .map_err(|error| io::Error::new(io::ErrorKind::BrokenPipe, error))
    }
}
