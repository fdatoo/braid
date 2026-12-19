// Keep the wrapper and declaration grammar together. Child declarations name
// an earlier load and the wrapper passes that loaded parent, not its raw key.
macro_rules! route {
    (
        $method:ident $path:expr;
        action: $action:expr,
        load: $root:ident = $load_root:path,
        $(child: $child:ident ($parent:ident) = $load_child:path,)*
        body: $format:ident $(($body:ty))?,
        response: $response:ty,
        rate: $rate:expr,
        deadline: $deadline:expr,
        body_cap: $cap:expr,
        $(csrf_exempt: $reason:literal,)?
        handle: $handle:path,
        replay: $replay:path,
    ) => {
        $crate::registry::Route {
            spec: $crate::registry::RouteSpec {
                method: $crate::registry::Method::$method,
                path: $path,
                action: $action,
                rate: $rate,
                deadline: $deadline,
                body_cap: $cap,
                csrf: $crate::registry::CsrfPolicy::for_method(
                    $crate::registry::Method::$method,
                    $crate::route_macro::route!(@exemption $($reason)?),
                ),
                request_type: $crate::route_macro::route!(@request_type $format $(($body))?),
                response_type: core::any::type_name::<$response>,
            },
            run: |spec, request| Box::pin(async move {
                let ctx = &request.context;
                let body = $crate::route_macro::route!(@decode request.body, $format $(($body))?);
                let $root: $crate::registry::Loaded<'_, _> = ($load_root)(ctx, &body)
                    .await?
                    .ok_or(braid_types::ErrorCode::NotFound)?;
                $(
                    let $child: $crate::registry::Loaded<'_, _> = {
                        let parent: &$crate::registry::Loaded<'_, _> = &$parent;
                        ($load_child)(ctx, parent, &body)
                            .await?
                            .ok_or(braid_types::ErrorCode::NotFound)?
                    };
                )*
                let target = $crate::route_macro::route!(@last $root $(, $child)*);
                $crate::registry::authorize(ctx.actor, spec.action, target)?;
                let response: $response = ($handle)(ctx.actor, $root.value, $($child.value,)* body)
                    .await?;
                serde_json::to_vec(&response).map_err(|_| braid_types::ErrorCode::Internal)
            }),
            #[cfg(test)]
            replay: $replay,
        }
    };
    (@decode $bytes:expr, empty) => {{
        if !$bytes.is_empty() {
            return Err(braid_types::ErrorCode::InvalidRequest);
        }
        $crate::registry::NoBody
    }};
    (@decode $bytes:expr, json($body:ty)) => {
        serde_json::from_slice::<$body>($bytes).map_err(|_| braid_types::ErrorCode::InvalidRequest)?
    };
    (@request_type empty) => { None };
    (@request_type json($body:ty)) => { Some(core::any::type_name::<$body>) };
    (@exemption) => { None };
    (@exemption $reason:literal) => { Some($reason) };
    (@last $last:ident) => { &$last };
    (@last $first:ident, $($rest:ident),+) => { $crate::route_macro::route!(@last $($rest),+) };
}

pub(crate) use route;
