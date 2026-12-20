use braid_api::http::WebApp;

/// The release app is embedded by `pnpm --dir web build` followed by Cargo.
/// A debug build instead expects `pnpm --dir web dev:proxy` on loopback.
pub const fn web_app() -> WebApp {
    #[cfg(debug_assertions)]
    {
        WebApp::vite()
    }
    #[cfg(not(debug_assertions))]
    {
        use braid_api::http::HashedAsset;
        const ASSETS: &[HashedAsset] = include!("../../../web/dist/.vite/braid-assets.rs");
        WebApp::embedded(include_bytes!("../../../web/dist/index.html"), ASSETS)
    }
}
