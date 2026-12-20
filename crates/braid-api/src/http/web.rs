use super::{input, output};
use crate::setup::{require_open, routes::api_error};
use braid_db::Db;
use braid_rt::{Duration, Runtime};
use braid_types::ErrorCode;
use bytes::Bytes;
use http::{HeaderValue, Method, header, request::Parts};
use http_body_util::{BodyExt, Full};

/// The first-party web app mounted beside, not inside, the API route table.
pub struct WebApp(Source);

enum Source {
    Embedded {
        index: &'static [u8],
        assets: &'static [HashedAsset],
    },
    #[cfg(debug_assertions)]
    Vite,
}

/// A trusted build artifact whose public filename contains a content hash.
pub struct HashedAsset {
    path: &'static str,
    bytes: &'static [u8],
}

impl HashedAsset {
    /// Records a root-relative `/assets/` URL and its compile-time bytes.
    pub const fn new(path: &'static str, bytes: &'static [u8]) -> Self {
        Self { path, bytes }
    }

    fn content_type(&self) -> &'static str {
        match self.path.rsplit_once('.').map(|(_, extension)| extension) {
            Some("js" | "mjs") => "text/javascript; charset=utf-8",
            Some("css") => "text/css; charset=utf-8",
            Some("woff2") => "font/woff2",
            Some("svg") => "image/svg+xml",
            Some("png") => "image/png",
            Some("jpg" | "jpeg") => "image/jpeg",
            Some("webp") => "image/webp",
            Some("wasm") => "application/wasm",
            _ => "application/octet-stream",
        }
    }
}

impl WebApp {
    /// Serve the trusted application shell and immutable build artifacts.
    pub const fn embedded(index: &'static [u8], assets: &'static [HashedAsset]) -> Self {
        Self(Source::Embedded { index, assets })
    }

    /// Proxy only browser reads to Vite at `127.0.0.1:5173`.
    #[cfg(debug_assertions)]
    pub const fn vite() -> Self {
        Self(Source::Vite)
    }

    #[cfg(debug_assertions)]
    pub(super) fn is_vite(&self) -> bool {
        matches!(self.0, Source::Vite)
    }

    pub(super) fn deadline(&self) -> Duration {
        match self.0 {
            Source::Embedded { .. } => Duration::ZERO,
            #[cfg(debug_assertions)]
            Source::Vite => braid_net::vite::DEADLINE,
        }
    }

    pub(super) async fn respond(
        &self,
        _rt: &impl Runtime,
        db: &impl Db,
        head: &Parts,
    ) -> Result<output::WireResponse, ErrorCode> {
        let path = web_path(&head.method, head.uri.path())?;
        if path.trim_end_matches('/') == "/setup" {
            require_open(db).await.map_err(api_error)?;
        }
        let head_only = head.method == Method::HEAD;
        match self.0 {
            Source::Embedded { index, assets } => {
                let (bytes, content_type, cache) = if first_segment(&path) == "assets" {
                    let asset = assets
                        .iter()
                        .find(|asset| asset.path == path)
                        .ok_or(ErrorCode::NotFound)?;
                    (
                        asset.bytes,
                        asset.content_type(),
                        "public, max-age=31536000, immutable",
                    )
                } else {
                    (index, "text/html; charset=utf-8", "no-store")
                };
                let body = Full::new(if head_only {
                    Bytes::new()
                } else {
                    Bytes::from_static(bytes)
                });
                let mut response = http::Response::new(body.boxed_unsync());
                response
                    .headers_mut()
                    .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
                response
                    .headers_mut()
                    .insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
                response
                    .headers_mut()
                    .insert(header::CONTENT_LENGTH, HeaderValue::from(bytes.len()));
                Ok(response)
            }
            #[cfg(debug_assertions)]
            Source::Vite => {
                // Vite sees a fixed upstream Host. Reject external browser
                // origins here before rewriting that header.
                if !input::localhost_host(&head.headers) {
                    return Err(ErrorCode::Forbidden);
                }
                let target = head.uri.path_and_query().ok_or(ErrorCode::InvalidRequest)?;
                let upstream = braid_net::vite::fetch(
                    _rt,
                    target,
                    head_only,
                    head.headers.get(header::ACCEPT),
                )
                .await
                .map_err(|_| ErrorCode::Unavailable)?;
                if upstream.status().is_informational()
                    || upstream.status().is_redirection()
                    || upstream.headers().contains_key(header::CONTENT_ENCODING)
                {
                    return Err(ErrorCode::Unavailable);
                }
                let (mut parts, bytes) = upstream.into_parts();
                let mut response = http::Response::new(Full::new(bytes).boxed_unsync());
                *response.status_mut() = parts.status;
                for name in [header::CONTENT_TYPE, header::CONTENT_LENGTH] {
                    if let Some(value) = parts.headers.remove(&name) {
                        response.headers_mut().insert(name, value);
                    }
                }
                // Do not relay cookies, redirects or the upstream's policies.
                Ok(response)
            }
        }
    }
}

fn first_segment(path: &str) -> &str {
    path.trim_start_matches('/').split('/').next().unwrap_or("")
}

fn is_reserved(path: &str) -> bool {
    matches!(first_segment(path), "api" | "healthz" | "readyz" | "-")
}

fn web_path<'a>(method: &Method, path: &'a str) -> Result<std::borrow::Cow<'a, str>, ErrorCode> {
    if !matches!(*method, Method::GET | Method::HEAD) || is_reserved(path) {
        return Err(ErrorCode::NotFound);
    }
    // Reserve these namespaces even when their first segment is encoded.
    // Do not let the downstream server normalize a different route.
    if path.starts_with("//") {
        return Err(ErrorCode::InvalidRequest);
    }
    let decoded = input::decode(path, false)?;
    if path.split('/').count() != decoded.split('/').count()
        || decoded.split('/').any(|part| {
            matches!(part, "." | "..")
                || part
                    .bytes()
                    .any(|byte| byte == b'\\' || byte.is_ascii_control())
        })
    {
        return Err(ErrorCode::InvalidRequest);
    }
    if is_reserved(&decoded) {
        return Err(ErrorCode::NotFound);
    }
    Ok(decoded)
}
