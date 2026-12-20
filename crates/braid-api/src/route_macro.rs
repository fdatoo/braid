// Match the same declaration into the inventory and dispatch arms. Keep the
// inventory independent of the Db backend so schema tools need only ROUTES.
macro_rules! routes {
    ($(
        $(#[$attr:meta])*
        $id:ident {
            $method:ident $path:expr;
            action: $action:expr,
            auth: $auth:expr,
            load: $root:ident = $load_root:path,
            $(child: $child:ident ($parent:ident) = $load_child:path,)*
            body: $format:ident $(($body:ty))?,
            response: $response:ty,
            $(stream: $stream:ty,)?
            $(session: $session:ident,)?
            rate: $rate:expr,
            deadline: $deadline:expr,
            body_cap: $cap:expr,
            $(csrf_exempt: $reason:literal,)?
            $(pagination: $pagination:ident,)?
            $(filters: $filters:expr,)?
            $(precondition: $precondition:ident,)?
            $(browser_reply: $browser_reply:ident,)?
            $(secure_browser_write: $secure:literal,)?
            handle: $handle:path,
            $(event_service: $events:ident,)?
            replay: $replay:path,
        }
    )+) => {
        enum RouteId {
            $($(#[$attr])* $id,)+
        }

        /// A registered route with typed loaders and an authorization-checked handler.
        pub struct Route {
            id: RouteId,
            spec: $crate::registry::RouteSpec,
            #[cfg(test)]
            replay: for<'a> fn(&'a braid_types::Actor) -> $crate::registry::Replay<'a>,
        }

        /// The API inventory used by HTTP wiring, schema generation and replay.
        pub static ROUTES: &[Route] = &[
            $(
                $(#[$attr])*
                Route {
                    id: RouteId::$id,
                    spec: $crate::registry::RouteSpec {
                        operation_id: stringify!($id),
                        browser_reply: $crate::route_macro::routes!(@browser_reply $($browser_reply)?)
                            .checked($auth, $crate::registry::Method::$method),
                        secure_browser_write: const {
                            let secure = $crate::route_macro::routes!(@secure_browser_write $($secure)?);
                            if secure {
                                assert!(matches!($auth, $crate::registry::Authentication::WebSession));
                                assert!(!$crate::registry::Method::$method.is_safe());
                                assert!($crate::route_macro::routes!(@exemption $($reason)?).is_none());
                            }
                            secure
                        },
                        method: $crate::registry::Method::$method,
                        path: $path,
                        action: $action,
                        authentication: $auth,
                        rate: $rate,
                        deadline: $deadline,
                        body_cap: $cap,
                        csrf: $crate::registry::CsrfPolicy::for_method(
                            $crate::registry::Method::$method,
                            $crate::route_macro::routes!(@exemption $($reason)?),
                        ),
                        cursor_paged: $crate::route_macro::routes!(@pagination $($pagination)?),
                        filters: $crate::route_macro::routes!(@filters $($pagination)? $(, $filters)?),
                        requires_if_match: $crate::route_macro::routes!(@precondition $($precondition)?),
                        server_sent_events: $crate::route_macro::routes!(@is_stream $($stream)?),
                        issues_session: $crate::route_macro::routes!(@issues_session $($session)?),
                        request_type: $crate::route_macro::routes!(@request_type $format $(($body))?),
                        request_schema: $crate::route_macro::routes!(@request_schema $format $(($body))?),
                        response_schema: schemars::SchemaGenerator::subschema_for::<$response>,
                    },
                    #[cfg(test)]
                    replay: $replay,
                },
            )+
        ];

        impl Route {
            /// Metadata for matching, applying limits and describing the current route.
            pub fn spec(&self) -> &$crate::registry::RouteSpec {
                &self.spec
            }

            /// Dispatch an authenticated JSON request without a live stream registry.
            /// The adapter owns request IDs, error rendering, streaming body caps,
            /// credential and CSRF verification, rate limiting and deadlines.
            pub async fn dispatch(
                &self,
                services: &$crate::registry::Services<'_, impl braid_db::Db>,
                request: $crate::registry::Request<'_>,
            ) -> Result<$crate::registry::RouteResponse, braid_types::ErrorCode> {
                self.require_open(services.db).await?;
                match self.dispatch_reply(services, request, None).await? {
                    $crate::registry::Reply::Json(body) => Ok(body),
                    $crate::registry::Reply::Events(_) => Err(braid_types::ErrorCode::Unavailable),
                }
            }

            pub(crate) async fn require_open(&self, db: &impl braid_db::Db) -> Result<(), braid_types::ErrorCode> {
                if self.spec.authentication == $crate::registry::Authentication::SetupToken {
                    $crate::setup::require_open(db).await.map_err($crate::setup::routes::api_error)?;
                }
                Ok(())
            }

            pub(crate) async fn dispatch_reply(
                &self,
                services: &$crate::registry::Services<'_, impl braid_db::Db>,
                request: $crate::registry::Request<'_>,
                events: Option<$crate::events::Call<'_>>,
            ) -> Result<$crate::registry::Reply, braid_types::ErrorCode> {
                $crate::registry::check_request(&self.spec, &request)?;
                let ctx = &request.context;
                match self.id {
                    $(
                        $(#[$attr])*
                        RouteId::$id => {
                            let body = $crate::route_macro::routes!(@decode request.body, $format $(($body))?);
                            let $root: $crate::registry::Loaded<'_, _> = ($load_root)(services, ctx, &body)
                                .await?
                                .ok_or(braid_types::ErrorCode::NotFound)?;
                            $(
                                let $child: $crate::registry::Loaded<'_, _> = {
                                    let parent: &$crate::registry::Loaded<'_, _> = &$parent;
                                    ($load_child)(services, ctx, parent, &body)
                                        .await?
                                        .ok_or(braid_types::ErrorCode::NotFound)?
                                };
                            )*
                            let target = $crate::route_macro::routes!(@last $root $(, $child)*);
                            $crate::registry::authorize(ctx.actor, self.spec.action, target)?;
                            let authorized = $crate::request_meta::AuthorizedRequest {
                                actor: ctx.actor,
                                metadata: request.metadata,
                                operation: self.spec.operation_id,
                            };
                            let response: $crate::route_macro::routes!(@handler_output $response $(, $stream)?) =
                                ($handle)(
                                    services, &authorized, $root.value, $($child.value,)* body,
                                    $($crate::route_macro::routes!(@event_arg events, $events),)?
                                ).await?.into();
                            $crate::route_macro::routes!(@check_page request.metadata, response $(, $pagination)?);
                            $crate::route_macro::routes!(@reply response $(, $stream)?)
                        }
                    )+
                }
            }
        }
    };
    (@decode $bytes:expr, empty) => {{
        if !$bytes.is_empty() {
            return Err(braid_types::ErrorCode::InvalidRequest);
        }
        $crate::registry::NoBody
    }};
    (@decode $bytes:expr, json($body:ty)) => {
        serde_json::from_slice::<$crate::FormObject<$body>>($bytes)
            .map_err(|_| braid_types::ErrorCode::InvalidRequest)?.0
    };
    (@request_type empty) => { None };
    (@request_type json($body:ty)) => { Some(core::any::type_name::<$body>) };
    (@request_schema empty) => { None };
    (@request_schema json($body:ty)) => { Some(schemars::SchemaGenerator::subschema_for::<$body>) };
    (@event_arg $service:ident, events) => { $service.ok_or(braid_types::ErrorCode::Unavailable)? };
    (@is_stream) => { false };
    (@is_stream $stream:ty) => { true };
    (@issues_session) => { false };
    (@issues_session issue) => { true };
    (@handler_output $response:ty) => { $crate::registry::SessionResponse<$response> };
    (@handler_output $response:ty, $stream:ty) => { $stream };
    (@reply $response:ident) => {
        $response.encode().map($crate::registry::Reply::Json)
    };
    (@reply $response:ident, $stream:ty) => { Ok($crate::registry::Reply::Events($response)) };
    (@exemption) => { None::<&'static str> };
    (@exemption $reason:literal) => { Some($reason) };
    (@pagination) => { false };
    (@browser_reply) => { $crate::registry::BrowserReply::None };
    (@browser_reply $reply:ident) => { $crate::registry::BrowserReply::$reply };
    (@secure_browser_write) => { false };
    (@secure_browser_write $secure:literal) => { $secure };
    (@pagination cursor) => { true };
    (@filters $($pagination:ident)?) => { &[] };
    (@filters cursor, $filters:expr) => { $filters };
    (@check_page $metadata:expr, $response:ident) => {};
    (@check_page $metadata:expr, $response:ident, cursor) => {
        $metadata.page.ok_or(braid_types::ErrorCode::InvalidRequest)?.check(&$response.body)?;
    };
    (@precondition) => { false };
    (@precondition if_match) => { true };
    (@last $last:ident) => { &$last };
    (@last $first:ident, $($rest:ident),+) => { $crate::route_macro::routes!(@last $($rest),+) };
}

pub(crate) use routes;
