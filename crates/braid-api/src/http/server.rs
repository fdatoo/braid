use super::{
    PasswordOrigin, SessionHeaders, WebApp, input,
    limits::{Limiter, RateLimits, RetryAfter},
    output,
    password::PasswordHttp,
    routes,
};
use crate::{
    Authentication, CsrfPolicy, CsrfProof, LoadContext, PasswordStarter, ROUTES, ReadinessProbe,
    Request, RequestMetadata, Route, RouteSpec, Services, events,
    identity::totp::{EnrollmentSession, TotpService},
    registry::{BrowserReply, Reply, password_routes::PasswordCall, totp_routes::EnrollmentCall},
    setup::{SetupPasswordHasher, routes::SetupService},
};
use braid_authz::Principal;
use braid_db::{Db, User};
use braid_net::HyperIo;
use braid_outbox::{
    Wake,
    live::{Cursor, Frame, Live, Stream},
};
use braid_rt::{Duration, Runtime, TcpListener, mpsc, oneshot};
use braid_types::{Actor, ErrorCode, RequestId, Timestamp, WebSessionId};
use futures_util::{
    FutureExt, StreamExt,
    future::{Either, Shared, select},
    stream::{FuturesUnordered, unfold},
};
use http::{HeaderMap, Uri, header, request::Parts};
use http_body_util::BodyExt;
use hyper::{
    body::{Body, Incoming},
    server::conn::http1,
    service::service_fn,
};
use std::{
    cell::Cell,
    fmt,
    future::pending,
    io,
    net::SocketAddr,
    num::NonZeroUsize,
    pin::pin,
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

/// Default HTTP port for `braid serve`.
pub const DEFAULT_PORT: u16 = 7420;

const MAX_REQUEST_CONNECTIONS: usize = 256;
const MAX_HTTP_BUFFER: usize = 16 * 1024;
const MAX_HEADERS: usize = 64;
const MAX_HEADER_BYTES: usize = 12 * 1024;
const HEADER_DEADLINE: Duration = Duration::from_secs(5);
const RESPONSE_GRACE: Duration = Duration::from_secs(5);
// An authorized live stream sends a frame at least every 15 seconds. Check
// progress on the socket, not on production of body frames into HTTP buffers.
const STREAM_PROGRESS_CHECK: Duration = Duration::from_secs(30);

/// Request data available to the configured credential and CSRF verifier.
pub struct VerifyRequest<'a> {
    /// Server-generated correlation ID for logs and audit records.
    pub id: RequestId,
    /// Accepted TCP peer, never a forwarded header.
    pub peer: SocketAddr,
    /// Matched route metadata.
    pub route: &'a RouteSpec,
    /// Original request URI. Do not log the query string.
    pub uri: &'a Uri,
    /// Raw header values. The verifier owns credential extraction.
    pub headers: &'a HeaderMap,
}

/// Authentication facts supplied by the trusted verifier.
pub struct Verified {
    /// An authenticated actor, or anonymous when no credential was supplied.
    pub actor: Actor,
    /// The enabled principal if authentication resolved one.
    pub principal: Option<Principal>,
    /// Nonsecret selector of the authenticated browser session, if any.
    pub web_session: Option<WebSessionId>,
    /// Account snapshot from verification of that exact browser session.
    /// Credential enrollment uses its authentication version as a fence.
    pub web_session_account: Option<User>,
    /// Verification result, not merely the presence of a token header.
    pub csrf: CsrfProof,
    /// Headers prepared by the browser verifier for a route that requests
    /// them. They are sent only after successful authorized dispatch.
    pub session_headers: Option<SessionHeaders>,
}

impl Verified {
    /// A request with no credential and no verified CSRF proof.
    pub fn anonymous() -> Self {
        Self {
            actor: Actor::Anonymous,
            principal: None,
            web_session: None,
            web_session_account: None,
            csrf: CsrfProof::MissingOrInvalid,
            session_headers: None,
        }
    }
}

/// Verifies credentials and CSRF through the application services. Rejected
/// credentials must return `Unauthenticated`, never an anonymous actor. Do
/// not verify passwords here: that is sign-in handler work under separate
/// rate limits. The transport imposes the route deadline on this work too.
pub trait Verifier: Send + Sync {
    /// Establish request identity and CSRF proof before dispatch.
    /// Live delivery calls this again with the original GET credential.
    /// Do not cache browser session or account liveness across calls.
    fn verify(
        &self,
        db: &impl Db,
        request: VerifyRequest<'_>,
    ) -> impl Future<Output = Result<Verified, ErrorCode>> + Send;
}

/// Verifier for deployments or probes with no credential store. Requests
/// carrying an authorization or cookie header are rejected.
pub struct AnonymousOnly;

impl Verifier for AnonymousOnly {
    async fn verify(
        &self,
        _db: &impl Db,
        request: VerifyRequest<'_>,
    ) -> Result<Verified, ErrorCode> {
        if request.headers.contains_key(header::AUTHORIZATION)
            || request.headers.contains_key(header::COOKIE)
        {
            return Err(ErrorCode::Unauthenticated);
        }
        Ok(Verified::anonymous())
    }
}

/// A bound HTTP/1 listener for the API route table and optional web app.
///
/// M0 serves one request per connection. It does not terminate TLS or trust
/// proxy headers. Put it behind a TLS proxy for browser sessions. Dropping
/// [`Server::serve`] closes the listener and its in-flight connections.
pub struct Server<R: Runtime, D, V> {
    rt: R,
    listener: R::TcpListener,
    db: Arc<D>,
    verifier: V,
    rate_limits: RateLimits,
    live: Live,
    readiness: Option<Box<dyn ReadinessProbe<D>>>,
    setup: Option<Box<dyn crate::setup::routes::ClaimService<D>>>,
    web: Option<WebApp>,
    https_ingress: bool,
    password: Option<PasswordHttp>,
}

/// A bind failure and the database still owned by the caller.
pub struct BindError<D> {
    db: D,
    error: io::Error,
}

impl<D> BindError<D> {
    /// Recover the database so it can be closed before releasing instance ownership.
    pub fn into_parts(self) -> (D, io::Error) {
        (self.db, self.error)
    }
}

impl<D> fmt::Debug for BindError<D> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BindError")
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

/// How the listener's active connections ended.
#[derive(Debug, PartialEq, Eq)]
pub enum DrainOutcome {
    /// All accepted connections finished before the grace period elapsed.
    Complete,
    /// Outstanding HTTP work was dropped when the grace period elapsed.
    TimedOut,
}

impl<R: Runtime, D: Db, V: Verifier> Server<R, D, V> {
    /// Bind with the production route inventory and default HTTP limits.
    /// Port zero selects an ephemeral port in both runtime implementations.
    pub async fn bind(rt: R, address: SocketAddr, db: D, verifier: V) -> io::Result<Self> {
        Self::bind_with_rate_limits(rt, address, db, verifier, RateLimits::default())
            .await
            .map_err(|failure| failure.error)
    }

    /// Bind with operator-configured HTTP limits, returning the database on failure.
    pub async fn bind_with_rate_limits(
        rt: R,
        address: SocketAddr,
        db: D,
        verifier: V,
        rate_limits: RateLimits,
    ) -> Result<Self, BindError<D>> {
        let listener = match rt.listen_tcp(address).await {
            Ok(listener) => listener,
            Err(error) => return Err(BindError { db, error }),
        };
        Ok(Self {
            rt,
            listener,
            db: Arc::new(db),
            verifier,
            rate_limits,
            live: Live::new(Wake::default()),
            readiness: None,
            setup: None,
            web: None,
            https_ingress: false,
            password: None,
        })
    }

    /// Lets transactional producers share this listener's outbox wake hints.
    /// Commits without a hint are still delivered by polling the same outbox.
    pub fn with_event_wake(mut self, wake: Wake) -> Self {
        self.live = Live::new(wake);
        self
    }

    /// Supplies the dependencies checked by `/readyz`.
    pub fn with_readiness(mut self, probe: impl ReadinessProbe<D> + 'static) -> Self {
        self.readiness = Some(Box::new(probe));
        self
    }

    /// Borrow the database for startup work after binding, before serving.
    pub fn database(&self) -> &D {
        &self.db
    }

    /// Mounts the first-party app without adding routes to the API inventory.
    #[must_use]
    pub fn with_web(mut self, web: WebApp) -> Self {
        self.web = Some(web);
        self
    }

    /// Emits HSTS when deployed behind an HTTPS-only public ingress. Call this
    /// only when the ingress guarantees HTTPS for all requests to this listener.
    /// Neither `Forwarded` nor `X-Forwarded-Proto` changes this policy.
    #[must_use]
    pub fn behind_https_ingress(mut self) -> Self {
        self.https_ingress = true;
        self
    }

    /// Shares the listener's database with a service that owns admitted work.
    pub fn shared_database(&self) -> Arc<D> {
        Arc::clone(&self.db)
    }

    /// Bound socket address.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Run the listener until it fails or the caller cancels it. A failed
    /// client connection cannot terminate the listener.
    pub async fn serve(self) -> io::Result<()> {
        self.serve_until(pending(), Duration::ZERO)
            .await
            .1
            .map(|_| ())
    }

    /// Stop accepting when shutdown resolves, close the listener, and let
    /// accepted connections finish for at most `grace`. End SSE bodies so
    /// browsers can reconnect without waiting out the drain. Returns the database
    /// only after all HTTP work is finished or cancelled, even on accept
    /// failure, and after admitted password work has finished accounting.
    pub async fn serve_until(
        self,
        shutdown: impl Future<Output = ()> + Send,
        grace: Duration,
    ) -> (Arc<D>, io::Result<DrainOutcome>) {
        #[cfg(debug_assertions)]
        if self.web.as_ref().is_some_and(WebApp::is_vite) {
            let allowed = self.local_addr().and_then(|addr| {
                if addr.ip().is_loopback() {
                    Ok(())
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "the Vite proxy requires a loopback listener",
                    ))
                }
            });
            if let Err(error) = allowed {
                return (self.db, Err(error));
            }
        }
        let Self {
            rt,
            mut listener,
            db,
            verifier,
            rate_limits,
            live,
            readiness,
            setup,
            web,
            https_ingress,
            password,
        } = self;
        let result = {
            let mut services = Services::new(db.as_ref()).with_readiness(readiness.as_deref());
            services.setup = setup.as_deref();
            let app = App {
                rt: &rt,
                services,
                verifier: &verifier,
                limiter: Limiter::new(rate_limits),
                live: &live,
                web: web.as_ref(),
                https_ingress,
                password: password.as_ref(),
            };
            let (promote, mut promoted) = mpsc::channel(NonZeroUsize::MIN);
            let (end_streams, draining) = oneshot::channel();
            let streaming = StreamingConnections {
                count: AtomicUsize::new(0),
                promote,
                draining: draining.shared(),
            };
            let mut active = FuturesUnordered::new();
            let mut shutdown = pin!(shutdown);
            let accepted = loop {
                let next = async {
                    if active.is_empty() {
                        Some(listener.accept().await)
                    } else if active.len() == MAX_REQUEST_CONNECTIONS + Live::MAX_STREAMS {
                        active.next().await;
                        None
                    } else if active.len() - streaming.count.load(Ordering::Relaxed)
                        >= MAX_REQUEST_CONNECTIONS
                    {
                        // An admitted stream frees an ordinary request slot.
                        select(active.next(), pin!(promoted.recv())).await;
                        None
                    } else {
                        // Releasing slots first keeps ready accepts from starving
                        // requests that already hold a socket.
                        match select(active.next(), pin!(listener.accept())).await {
                            Either::Left(_) => None,
                            Either::Right((accepted, _)) => Some(accepted),
                        }
                    }
                };
                // Check shutdown at each accept, even under a steady load.
                let next = match select(shutdown.as_mut(), pin!(next)).await {
                    Either::Left(_) => break Ok(()),
                    Either::Right((next, _)) => next,
                };
                match next {
                    Some(Ok((stream, peer))) => {
                        active.push(app.connection(stream, peer, &streaming))
                    }
                    Some(Err(error))
                        if !matches!(
                            error.kind(),
                            io::ErrorKind::ConnectionAborted | io::ErrorKind::Interrupted
                        ) =>
                    {
                        break Err(error);
                    }
                    _ => {}
                }
            };
            drop(listener);
            let _ = end_streams.send(());
            let drained = if active.is_empty()
                || rt
                    .timeout(grace, async { while active.next().await.is_some() {} })
                    .await
                    .is_ok()
            {
                DrainOutcome::Complete
            } else {
                DrainOutcome::TimedOut
            };
            accepted.map(|()| drained)
        };
        if let Some(password) = password {
            password.starter.drain().await;
        }
        (db, result)
    }
}

impl<R: Runtime, D: Db> Server<R, D, super::SessionCookies> {
    /// Installs sign-in and HTTPS TOTP enrollment using the same cookie
    /// policy as session verification. Both paths use this one TOTP service
    /// and the listener's runtime, which must share the writer's clock origin.
    pub fn with_password_sign_in(
        mut self,
        origin: PasswordOrigin,
        starter: impl PasswordStarter + 'static,
        totp: TotpService,
    ) -> Self {
        self.password = Some(PasswordHttp {
            origin,
            starter: Box::new(starter),
            totp,
            cookies: self.verifier,
        });
        self
    }

    /// Installs one first-run hash admission slot. The claim issues cookies
    /// with the same policy this listener uses to verify browser sessions.
    #[must_use]
    pub fn with_first_run_setup(mut self, hasher: impl SetupPasswordHasher + 'static) -> Self {
        self.setup = Some(Box::new(SetupService::new(
            self.rt.clone(),
            hasher,
            self.verifier,
        )));
        self
    }
}

struct StreamingConnections {
    count: AtomicUsize,
    promote: mpsc::Sender<()>,
    draining: Shared<oneshot::Receiver<()>>,
}

struct StreamingSlot<'a>(&'a AtomicUsize);

impl Drop for StreamingSlot<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

pub(super) struct App<'a, R, D: Db, V> {
    pub(super) rt: &'a R,
    pub(super) services: Services<'a, D>,
    pub(super) verifier: &'a V,
    pub(super) limiter: Limiter,
    pub(super) live: &'a Live,
    pub(super) web: Option<&'a WebApp>,
    pub(super) https_ingress: bool,
    pub(super) password: Option<&'a PasswordHttp>,
}

enum DispatchError {
    Api(ErrorCode),
    Limited(RetryAfter),
}

impl From<ErrorCode> for DispatchError {
    fn from(code: ErrorCode) -> Self {
        Self::Api(code)
    }
}

impl From<RetryAfter> for DispatchError {
    fn from(delay: RetryAfter) -> Self {
        Self::Limited(delay)
    }
}

// Hyper owns a 'static body. Its one-slot demand channel lets the connection
// do the Db and verifier work without detaching a task or queuing events.
pub(super) struct EventFeed {
    stream: Stream,
    head: Parts,
    route: &'static RouteSpec,
    pull: mpsc::Receiver<oneshot::Sender<Frame>>,
}

impl<R: Runtime, D: Db, V: Verifier> App<'_, R, D, V> {
    async fn connection(
        &self,
        stream: R::TcpStream,
        peer: SocketAddr,
        streaming: &StreamingConnections,
    ) {
        let (ready, parsed) = oneshot::channel();
        let ready = Cell::new(Some(ready));
        let (admit, stream_admitted) = oneshot::channel();
        let admit = Cell::new(Some(admit));
        let written = AtomicU64::new(0);
        let service = service_fn(move |request: http::Request<Incoming>| {
            let ready = ready.take();
            let admit = admit.take();
            async move {
                let id = request_id(self.rt)?;
                let matched = match_request(&request);
                let budget = match (matched, self.web) {
                    (Ok(route), _) => route.spec().deadline,
                    (Err(ErrorCode::NotFound), Some(web)) => web.deadline(),
                    _ => Duration::ZERO,
                };
                if let Some(ready) = ready {
                    let _ = ready.send((id, budget));
                }
                let response = self.respond(id, peer, matched, request, admit).await;
                Ok::<_, io::Error>(response)
            }
        });
        let mut conn = pin!(
            http1::Builder::new()
                .keep_alive(false)
                .auto_date_header(false)
                // Leave Hyper's default hard header count above our API
                // budget so well-formed requests can get a typed 431.
                .max_header_size(MAX_HTTP_BUFFER)
                .max_buf_size(MAX_HTTP_BUFFER)
                .header_read_timeout(None)
                .serve_connection(HyperIo::counting(stream, &written), service)
        );
        let head = self
            .rt
            .timeout(HEADER_DEADLINE, async {
                match select(conn.as_mut(), parsed).await {
                    Either::Left((result, mut parsed)) => {
                        let id = parsed.try_recv().ok().flatten().map(|(id, _)| id);
                        Either::Left((id, result))
                    }
                    Either::Right((admitted, _)) => Either::Right(admitted),
                }
            })
            .await;
        let (id, result) = match head {
            Ok(Either::Left((id, result))) => (id, Ok(result)),
            Ok(Either::Right(Ok((id, budget)))) => {
                let deadline =
                    self.response_deadline(budget, id, peer, stream_admitted, &written, streaming);
                let result = match select(pin!(deadline), conn).await {
                    Either::Left((reason, _)) => Err(reason),
                    Either::Right((result, _)) => Ok(result),
                };
                (Some(id), result)
            }
            Ok(Either::Right(Err(_))) => {
                log_transport_failure(None, "connection_closed");
                return;
            }
            Err(_) => {
                log_transport_failure(None, "head_deadline");
                return;
            }
        };
        match result {
            Ok(Ok(())) if id.is_none() => log_transport_failure(None, "connection_closed"),
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                let reason = if err.is_parse_too_large() {
                    "parser_limit"
                } else if err.is_parse() {
                    "invalid_framing"
                } else {
                    "connection_closed"
                };
                log_transport_failure(id, reason);
            }
            Err(reason) => log_transport_failure(id, reason),
        }
    }

    async fn response_deadline(
        &self,
        budget: Duration,
        id: RequestId,
        peer: SocketAddr,
        admitted: oneshot::Receiver<EventFeed>,
        written: &AtomicU64,
        streaming: &StreamingConnections,
    ) -> &'static str {
        let admitted = async {
            match admitted.await {
                Ok(feed) => feed,
                // JSON responses keep the ordinary write deadline.
                Err(_) => pending().await,
            }
        };
        let Ok(feed) = self
            .rt
            .timeout(budget.saturating_add(RESPONSE_GRACE), admitted)
            .await
        else {
            return "response_deadline";
        };
        streaming.count.fetch_add(1, Ordering::Relaxed);
        let _slot = StreamingSlot(&streaming.count);
        let _ = streaming.promote.try_send(());
        let watchdog = async {
            let mut previous = written.load(Ordering::Relaxed);
            loop {
                self.rt.sleep(STREAM_PROGRESS_CHECK).await;
                let current = written.load(Ordering::Relaxed);
                if current == previous {
                    return "stream_write_idle";
                }
                previous = current;
            }
        };
        let pump = async {
            select(
                streaming.draining.clone(),
                pin!(self.pump_events(feed, id, peer)),
            )
            .await;
            // Closing the feed wakes Hyper so it can finish HTTP framing.
            pending().await
        };
        match select(pin!(watchdog), pin!(pump)).await {
            Either::Left((reason, _)) | Either::Right((reason, _)) => reason,
        }
    }

    pub(super) async fn respond<B: Body<Data = bytes::Bytes> + Send + Unpin>(
        &self,
        id: RequestId,
        peer: SocketAddr,
        matched: Result<&'static Route, ErrorCode>,
        request: http::Request<B>,
        streaming: Option<oneshot::Sender<EventFeed>>,
    ) -> output::WireResponse {
        let (head, body) = request.into_parts();
        let mut actor = "unverified";
        let result = match (matched, self.web) {
            (Ok(route), _) => {
                let spec = route.spec();
                let reply = self
                    .rt
                    .timeout(
                        spec.deadline,
                        self.dispatch(route, &head, body, id, peer, &mut actor),
                    )
                    .await
                    .unwrap_or(Err(ErrorCode::DeadlineExceeded.into()));
                match reply {
                    Ok(Reply::Json(json)) => Ok(output::success(json)),
                    Ok(Reply::Events(stream)) if let Some(streaming) = streaming => {
                        let (demand, pull) = mpsc::channel(NonZeroUsize::MIN);
                        let _ = streaming.send(EventFeed {
                            stream,
                            head,
                            route: spec,
                            pull,
                        });
                        let frames = unfold(demand, |demand| async move {
                            let (send, receive) = oneshot::channel();
                            demand.try_send(send).ok()?;
                            let frame = receive.await.ok()?;
                            Some((frame, demand))
                        });
                        Ok(output::events(frames))
                    }
                    Ok(Reply::Events(_)) => Err(ErrorCode::Unavailable.into()),
                    Err(error) => Err(error),
                }
            }
            (Err(ErrorCode::NotFound), Some(web)) => web
                .respond(self.rt, self.services.db, &head)
                .await
                .map_err(Into::into),
            (Err(error), _) => Err(error.into()),
        };
        let (mut response, error) = match result {
            Ok(response) => (response, None),
            Err(DispatchError::Api(code)) => (output::error(id, code), Some(code)),
            Err(DispatchError::Limited(delay)) => (
                output::rate_limited(id, delay),
                Some(ErrorCode::RateLimited),
            ),
        };
        output::finish(&mut response, id, self.https_ingress);
        // Apply the private override after common framing so a hidden
        // registered route and an unknown path also share header order.
        if matched.is_ok_and(|route| route.spec().authentication != crate::Authentication::Public) {
            response.headers_mut().insert(
                header::CACHE_CONTROL,
                http::HeaderValue::from_static("no-store"),
            );
        }
        let spec = matched.ok().map(Route::spec);
        let action = spec.map(|spec| tracing::field::debug(spec.action));
        tracing::info!(
            request_id = %id,
            route = spec.map_or("", |spec| spec.path),
            action,
            actor,
            status = response.status().as_u16(),
            ?error,
            "HTTP request"
        );
        response
    }

    async fn pump_events(&self, feed: EventFeed, id: RequestId, peer: SocketAddr) {
        let EventFeed {
            mut stream,
            head,
            route,
            mut pull,
        } = feed;
        while let Some(send) = pull.recv().await {
            let next = stream
                .next(self.services.db, self.rt, || async {
                    let verified = self
                        .verifier
                        .verify(
                            self.services.db,
                            VerifyRequest {
                                id,
                                peer,
                                route,
                                uri: &head.uri,
                                headers: &head.headers,
                            },
                        )
                        .await?;
                    crate::registry::require_credentials(
                        route,
                        &verified.actor,
                        verified.web_session,
                    )?;
                    // The registry has the original viewer; the shell checks
                    // this fresh principal against it with EventsRead.
                    match verified.actor {
                        Actor::User { user } => Ok(verified.principal.filter(|p| p.user == user)),
                        _ => Ok(None),
                    }
                })
                .await;
            match next {
                Ok(frame) => {
                    if send.send(frame).is_err() {
                        break;
                    }
                }
                Err(code) => {
                    tracing::debug!(request_id = %id, ?code, "HTTP event stream closed");
                    break;
                }
            }
        }
    }

    async fn dispatch<B: Body<Data = bytes::Bytes> + Send + Unpin>(
        &self,
        route: &Route,
        head: &Parts,
        body: B,
        id: RequestId,
        peer: SocketAddr,
        actor: &mut &'static str,
    ) -> Result<Reply, DispatchError> {
        let spec = route.spec();
        let ip = peer.ip();
        // Closed setup must look like any unknown path even if the caller
        // exhausted its bucket, sent a stale cookie, or never finishes a body.
        route.require_open(self.services.db).await?;
        self.limiter.before_verify(spec.rate, ip, self.rt)?;
        // Loopback cannot issue a second-factor password continuation.
        if spec.secure_browser_write && !self.https_ingress {
            return Err(ErrorCode::NotFound.into());
        }
        let pending;
        let password = match spec.authentication {
            Authentication::PasswordSignIn | Authentication::PasswordContinuation => {
                let password = self
                    .password
                    .filter(|config| {
                        config.origin.is_https() == self.https_ingress
                            && config.cookies.is_secure() == self.https_ingress
                    })
                    .ok_or(ErrorCode::NotFound)?;
                if !self.https_ingress {
                    if spec.authentication == Authentication::PasswordContinuation {
                        return Err(ErrorCode::NotFound.into());
                    }
                    if !(ip.is_loopback() && input::localhost_host(&head.headers)) {
                        return Err(ErrorCode::Forbidden.into());
                    }
                }
                if !password.origin.accepts(&head.headers) || head.uri.query().is_some() {
                    return Err(ErrorCode::Forbidden.into());
                }
                pending = if spec.authentication == Authentication::PasswordContinuation {
                    SessionHeaders::read_pending_password(&head.headers, ip).ok()
                } else {
                    None
                };
                Some(PasswordCall {
                    starter: password.starter.as_ref(),
                    rt: self.rt,
                    totp: &password.totp,
                    pending: pending.as_ref(),
                    cookies: password.cookies,
                    allow_second_factor: self.https_ingress,
                })
            }
            _ => None,
        };
        if spec.authentication == Authentication::SetupToken {
            // The setup token is the only credential here. Never use ambient
            // cookies, but require a local origin when TLS is not at ingress.
            if !self.https_ingress && !(ip.is_loopback() && input::localhost_host(&head.headers)) {
                return Err(ErrorCode::Forbidden.into());
            }
        }
        let verified = if password.is_some() || spec.authentication == Authentication::SetupToken {
            // These routes use their own credential instead of an old session.
            Ok(Verified::anonymous())
        } else {
            self.verifier
                .verify(
                    self.services.db,
                    VerifyRequest {
                        id,
                        peer,
                        route: spec,
                        uri: &head.uri,
                        headers: &head.headers,
                    },
                )
                .await
        };
        let rate_actor = match &verified {
            Ok(verified) => {
                *actor = actor_kind(&verified.actor);
                &verified.actor
            }
            // A rejected credential spends the peer's budget but never
            // becomes an anonymous request for dispatch.
            Err(ErrorCode::Unauthenticated) => &Actor::Anonymous,
            Err(code) => return Err((*code).into()),
        };
        self.limiter
            .after_verify(spec.rate, ip, rate_actor, self.rt)?;
        let mut verified = verified?;
        crate::registry::require_credentials(spec, &verified.actor, verified.web_session)?;
        if spec.csrf == CsrfPolicy::Required && verified.csrf != CsrfProof::Verified {
            return Err(ErrorCode::Forbidden.into());
        }
        let enrollment = if spec.secure_browser_write {
            let config = self
                .password
                .filter(|config| config.origin.is_https() && config.cookies.is_secure())
                .ok_or(ErrorCode::Unavailable)?;
            if head.uri.query().is_some() {
                return Err(ErrorCode::InvalidRequest.into());
            }
            if !config.origin.accepts(&head.headers) {
                return Err(ErrorCode::Forbidden.into());
            }
            let id = verified.web_session.ok_or(ErrorCode::Unauthenticated)?;
            let account = verified
                .web_session_account
                .as_ref()
                .ok_or(ErrorCode::Unauthenticated)?;
            Some(EnrollmentCall {
                service: &config.totp,
                session: EnrollmentSession { id, account },
                rt: self.rt,
                issuer: &config.origin.totp_issuer,
            })
        } else {
            None
        };
        let session_headers = if spec.browser_reply == BrowserReply::None {
            None
        } else {
            // Do not commit a sign-out unless this verifier can clear the
            // cookie it accepted. Never send the headers for a failed write.
            Some(verified.session_headers.take().ok_or(ErrorCode::Internal)?)
        };
        let if_match = if spec.requires_if_match {
            Some(input::if_match(&head.headers)?)
        } else {
            // Never silently run an unconditional write when the caller
            // supplied a precondition this route does not implement.
            if !spec.method.is_safe() && head.headers.contains_key(header::IF_MATCH) {
                return Err(ErrorCode::InvalidRequest.into());
            }
            None
        };
        let page = spec
            .cursor_paged
            .then(|| input::page_request(head.uri.query().unwrap_or_default(), spec.filters))
            .transpose()?;
        let idempotency_key = if spec.method.is_safe() {
            None
        } else {
            input::idempotency_key(&head.headers)?
        };
        let captures = routes::captures(spec.path, head.uri.path())?;
        let params: Vec<_> = captures
            .iter()
            .map(|(name, value)| (*name, value.as_ref()))
            .collect();
        let body = read_body(body, spec.body_cap).await?;
        if spec.request_type.is_some() {
            input::is_json(&head.headers)?;
            if head.headers.contains_key(header::CONTENT_ENCODING) {
                return Err(ErrorCode::InvalidRequest.into());
            }
        }
        let cursor = if spec.server_sent_events {
            input::event_cursor(&head.headers)?
        } else {
            Cursor::Fresh
        };
        // Keep the transport-to-registry adaptation here so matching,
        // deadlines and authentication do not depend on the dispatch shape.
        let mut reply = route
            .dispatch_reply(
                &self.services.for_request(password, enrollment),
                Request {
                    context: LoadContext {
                        actor: &verified.actor,
                        principal: verified.principal,
                        params: &params,
                    },
                    body: &body,
                    csrf: verified.csrf,
                    metadata: RequestMetadata {
                        id,
                        peer_ip: ip,
                        device_description: input::device_description(&head.headers),
                        web_session: verified.web_session,
                        idempotency_key,
                        if_match,
                        page: page.as_ref(),
                    },
                },
                Some(events::Call {
                    live: self.live,
                    cursor,
                }),
            )
            .await?;
        if let Some(headers) = session_headers {
            let Reply::Json(response) = &mut reply else {
                return Err(ErrorCode::Internal.into());
            };
            response.session = Some(headers);
        }
        Ok(reply)
    }
}

pub(super) fn match_request<B>(request: &http::Request<B>) -> Result<&'static Route, ErrorCode> {
    let headers = request.headers();
    // HeaderMap retains repeated field values. Measure parsed fields rather
    // than attempting to account for raw whitespace or parse framing twice.
    if headers.len() > MAX_HEADERS
        || headers
            .iter()
            .map(|(name, value)| name.as_str().len() + value.len())
            .sum::<usize>()
            > MAX_HEADER_BYTES
    {
        return Err(ErrorCode::HeadersTooLarge);
    }
    routes::find(ROUTES, request.method(), request.uri())
}

fn log_transport_failure(id: Option<RequestId>, reason: &'static str) {
    if let Some(id) = id {
        tracing::debug!(request_id = %id, reason, "HTTP transport failure after request head");
    } else {
        tracing::debug!(reason, "HTTP transport failure before request");
    }
}

fn actor_kind(actor: &Actor) -> &'static str {
    match actor {
        Actor::Anonymous => "anonymous",
        Actor::User { .. } => "user",
        Actor::Token { .. } => "token",
        Actor::Session { .. } => "session",
        Actor::Reviewer { .. } => "reviewer",
        Actor::Job { .. } => "job",
        Actor::DeployKey { .. } => "deploy_key",
        Actor::Braid { .. } => "braid",
    }
}

async fn read_body<B: Body<Data = bytes::Bytes> + Unpin>(
    mut body: B,
    cap: usize,
) -> Result<Vec<u8>, ErrorCode> {
    if body.size_hint().lower() > cap as u64 {
        return Err(ErrorCode::PayloadTooLarge);
    }
    let mut bytes = Vec::new();
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|_| ErrorCode::InvalidRequest)?;
        // There is no trailer-based API input. Use only bounded JSON data.
        let data = frame.into_data().map_err(|_| ErrorCode::InvalidRequest)?;
        if data.len() > cap - bytes.len() {
            return Err(ErrorCode::PayloadTooLarge);
        }
        bytes.extend_from_slice(&data);
    }
    Ok(bytes)
}

fn request_id(rt: &impl Runtime) -> io::Result<RequestId> {
    let mut entropy = [0; 10];
    if let Err(error) = rt.fill_bytes(&mut entropy) {
        tracing::error!("Cannot generate a request ID");
        return Err(error);
    }
    // A clock set before the epoch must not take request correlation down.
    const LAST_UUID_MICROSECOND: i64 = (1 << 48) * 1000 - 1;
    let micros = rt.now().as_unix_micros().clamp(0, LAST_UUID_MICROSECOND);
    RequestId::from_timestamp(Timestamp::from_unix_micros(micros), entropy)
        .map_err(io::Error::other)
}
