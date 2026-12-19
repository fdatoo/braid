These fixtures expand the production macro against the real registry. The
positive case checks that the fixture has access to the same private types
and functions as a route author.

```standalone_crate
# mod route_macro { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/route_macro.rs")); }
# mod registry {
# include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/registry.rs"));
const VALID: Route = route_macro::route! {
    Get "/fixture";
    action: Action::HealthRead,
    load: instance = load_instance,
    body: empty,
    response: Health,
    rate: RateLimit::Health,
    deadline: Duration::from_secs(1),
    body_cap: 0,
    handle: health,
    replay: health_fixture,
};
# pub fn check() { assert_eq!(VALID.spec().path, "/fixture"); }
# }
# fn main() { registry::check(); }
```

`wa_3_missing_action`: authentication alone cannot register a route.

```compile_fail
# mod route_macro { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/route_macro.rs")); }
# mod registry {
# include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/registry.rs"));
const WA_3_MISSING_ACTION: Route = route_macro::route! {
    Get "/fixture";
    load: instance = load_instance,
    body: empty,
    response: Health,
    rate: RateLimit::Health,
    deadline: Duration::from_secs(1),
    body_cap: 0,
    handle: health,
    replay: health_fixture,
};
# }
# fn main() {}
```

`wa_3_missing_loader`: an action without a live resource is insufficient.

```compile_fail
# mod route_macro { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/route_macro.rs")); }
# mod registry {
# include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/registry.rs"));
const WA_3_MISSING_LOADER: Route = route_macro::route! {
    Get "/fixture";
    action: Action::HealthRead,
    body: empty,
    response: Health,
    rate: RateLimit::Health,
    deadline: Duration::from_secs(1),
    body_cap: 0,
    handle: health,
    replay: health_fixture,
};
# }
# fn main() {}
```

`wa_3_child_without_parent`: a child declaration needs an earlier loaded
parent, not a key from the URL.

```compile_fail,E0425
# mod route_macro { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/route_macro.rs")); }
# mod registry {
# include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/registry.rs"));
# async fn load_child(
#     ctx: &LoadContext<'_>, _parent: &Loaded<'_, ()>, body: &NoBody,
# ) -> Result<Option<Loaded<'static, ()>>, ErrorCode> {
#     load_instance(ctx, body).await
# }
# async fn handle_child(actor: &Actor, _instance: (), child: (), body: NoBody)
#     -> Result<Health, ErrorCode> {
#     health(actor, child, body).await
# }
const WA_3_CHILD_WITHOUT_PARENT: Route = route_macro::route! {
    Get "/fixture";
    action: Action::HealthRead,
    load: instance = load_instance,
    child: child(missing_parent) = load_child,
    body: empty,
    response: Health,
    rate: RateLimit::Health,
    deadline: Duration::from_secs(1),
    body_cap: 0,
    handle: handle_child,
    replay: health_fixture,
};
# }
# fn main() {}
```

`wa_3_child_loader_requires_parent_argument`: a loader that accepts only
the request context and body cannot be used for a child.

```compile_fail,E0061
# mod route_macro { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/route_macro.rs")); }
# mod registry {
# include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/registry.rs"));
# async fn handle_child(actor: &Actor, _instance: (), child: (), body: NoBody)
#     -> Result<Health, ErrorCode> {
#     health(actor, child, body).await
# }
const WA_3_CHILD_LOADER_REQUIRES_PARENT_ARGUMENT: Route = route_macro::route! {
    Get "/fixture";
    action: Action::HealthRead,
    load: instance = load_instance,
    child: child(instance) = load_instance,
    body: empty,
    response: Health,
    rate: RateLimit::Health,
    deadline: Duration::from_secs(1),
    body_cap: 0,
    handle: handle_child,
    replay: health_fixture,
};
# }
# fn main() {}
```
