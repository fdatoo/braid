These fixtures expand the production macro against the real registry. The
positive case checks that the fixture has access to the same private types
and functions as a route author.

```standalone_crate
# mod http { pub use braid_api::http::SessionHeaders; }
# mod events { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/events.rs")); }
# mod form { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/form.rs")); }
# use form::FormObject;
# mod request_meta { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/request_meta.rs")); }
# mod route_macro { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/route_macro.rs")); }
# mod registry {
# include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/registry.rs"));
# mod fixture { use super::*;
route_macro::routes! { Valid {
    Get "/fixture";
    action: Action::HealthRead,
    auth: Authentication::Public,
    load: instance = load_instance,
    body: empty,
    response: Health,
    rate: RateLimit::Health,
    deadline: Duration::from_secs(1),
    body_cap: 0,
    handle: health,
    replay: health_fixture,
} }
# }
# pub fn check() { assert_eq!(fixture::ROUTES[0].spec().path, "/fixture"); }
# }
# fn main() { registry::check(); }
```

`wa_3_missing_action`: authentication alone cannot register a route.

```compile_fail
# mod http { pub use braid_api::http::SessionHeaders; }
# mod events { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/events.rs")); }
# mod form { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/form.rs")); }
# use form::FormObject;
# mod request_meta { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/request_meta.rs")); }
# mod route_macro { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/route_macro.rs")); }
# mod registry {
# include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/registry.rs"));
# mod fixture { use super::*;
route_macro::routes! { Wa3MissingAction {
    Get "/fixture";
    auth: Authentication::Public,
    load: instance = load_instance,
    body: empty,
    response: Health,
    rate: RateLimit::Health,
    deadline: Duration::from_secs(1),
    body_cap: 0,
    handle: health,
    replay: health_fixture,
} }
# }
# }
# fn main() {}
```

`wa_3_missing_loader`: an action without a live resource is insufficient.

```compile_fail
# mod http { pub use braid_api::http::SessionHeaders; }
# mod events { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/events.rs")); }
# mod form { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/form.rs")); }
# use form::FormObject;
# mod request_meta { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/request_meta.rs")); }
# mod route_macro { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/route_macro.rs")); }
# mod registry {
# include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/registry.rs"));
# mod fixture { use super::*;
route_macro::routes! { Wa3MissingLoader {
    Get "/fixture";
    action: Action::HealthRead,
    auth: Authentication::Public,
    body: empty,
    response: Health,
    rate: RateLimit::Health,
    deadline: Duration::from_secs(1),
    body_cap: 0,
    handle: health,
    replay: health_fixture,
} }
# }
# }
# fn main() {}
```

`wa_3_child_without_parent`: a child declaration needs an earlier loaded
parent, not a key from the URL.

```compile_fail,E0425
# mod http { pub use braid_api::http::SessionHeaders; }
# mod events { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/events.rs")); }
# mod form { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/form.rs")); }
# use form::FormObject;
# mod request_meta { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/request_meta.rs")); }
# mod route_macro { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/route_macro.rs")); }
# mod registry {
# include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/registry.rs"));
# mod fixture { use super::*;
# async fn load_child(
#     services: &Services<'_, impl Db>, ctx: &LoadContext<'_>,
#     _parent: &Loaded<'_, ()>, body: &NoBody,
# ) -> Result<Option<Loaded<'static, ()>>, ErrorCode> {
#     load_instance(services, ctx, body).await
# }
# async fn handle_child(
#     services: &Services<'_, impl Db>, request: &crate::request_meta::AuthorizedRequest<'_>,
#     _instance: (), child: (), body: NoBody,
# )
#     -> Result<Health, ErrorCode> {
#     health(services, request, child, body).await
# }
route_macro::routes! { Wa3ChildWithoutParent {
    Get "/fixture";
    action: Action::HealthRead,
    auth: Authentication::Public,
    load: instance = load_instance,
    child: child(missing_parent) = load_child,
    body: empty,
    response: Health,
    rate: RateLimit::Health,
    deadline: Duration::from_secs(1),
    body_cap: 0,
    handle: handle_child,
    replay: health_fixture,
} }
# }
# }
# fn main() {}
```

`wa_3_child_loader_requires_parent_argument`: a loader that accepts only
the request context and body cannot be used for a child.

```compile_fail,E0061
# mod http { pub use braid_api::http::SessionHeaders; }
# mod events { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/events.rs")); }
# mod form { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/form.rs")); }
# use form::FormObject;
# mod request_meta { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/request_meta.rs")); }
# mod route_macro { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/route_macro.rs")); }
# mod registry {
# include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/registry.rs"));
# mod fixture { use super::*;
# async fn handle_child(
#     services: &Services<'_, impl Db>, request: &crate::request_meta::AuthorizedRequest<'_>,
#     _instance: (), child: (), body: NoBody,
# )
#     -> Result<Health, ErrorCode> {
#     health(services, request, child, body).await
# }
route_macro::routes! { Wa3ChildLoaderRequiresParentArgument {
    Get "/fixture";
    action: Action::HealthRead,
    auth: Authentication::Public,
    load: instance = load_instance,
    child: child(instance) = load_instance,
    body: empty,
    response: Health,
    rate: RateLimit::Health,
    deadline: Duration::from_secs(1),
    body_cap: 0,
    handle: handle_child,
    replay: health_fixture,
} }
# }
# }
# fn main() {}
```
