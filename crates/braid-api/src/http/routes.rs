use super::input::decode;
use crate::{Method, Route};
use braid_types::ErrorCode;
use http::Uri;
use std::borrow::Cow;

pub(super) const MAX_TARGET_BYTES: usize = 4096;

pub(super) fn find<'a>(
    routes: &'a [Route],
    method: &http::Method,
    uri: &Uri,
) -> Result<&'a Route, ErrorCode> {
    if uri.scheme().is_some()
        || uri.authority().is_some()
        || !uri.path().starts_with('/')
        || uri
            .path_and_query()
            .is_some_and(|target| target.as_str().len() > MAX_TARGET_BYTES)
    {
        return Err(ErrorCode::InvalidRequest);
    }
    let path = uri.path();
    if !matches!(path, "/healthz" | "/readyz" | "/api/v1") && !path.starts_with("/api/v1/") {
        return Err(ErrorCode::NotFound);
    }
    routes
        .iter()
        .filter(|route| {
            method_matches(route.spec().method, method) && matches(route.spec().path, path)
        })
        // At the first differing segment, a literal wins over a capture.
        .max_by(|a, b| literals(a.spec().path).cmp(literals(b.spec().path)))
        .ok_or(ErrorCode::NotFound)
}

fn matches(template: &str, path: &str) -> bool {
    let mut segments = path.split('/');
    for expected in template.split('/') {
        let Some(actual) = segments.next() else {
            return false;
        };
        if expected != actual && (actual.is_empty() || param_name(expected).is_none()) {
            return false;
        }
    }
    segments.next().is_none()
}

fn literals(template: &str) -> impl Iterator<Item = bool> {
    template
        .split('/')
        .map(|segment| param_name(segment).is_none())
}

pub(super) fn captures<'a>(
    template: &'static str,
    path: &'a str,
) -> Result<Vec<(&'static str, Cow<'a, str>)>, ErrorCode> {
    template
        .split('/')
        .zip(path.split('/'))
        .filter_map(|(expected, raw)| {
            let name = param_name(expected)?;
            Some(decode(raw, false).and_then(|value| {
                if matches!(&*value, "." | "..")
                    || value
                        .bytes()
                        .any(|b| b.is_ascii_control() || matches!(b, b'/' | b'\\'))
                {
                    return Err(ErrorCode::InvalidRequest);
                }
                Ok((name, value))
            }))
        })
        .collect()
}

fn param_name(template: &str) -> Option<&str> {
    template.strip_prefix('{')?.strip_suffix('}')
}

fn method_matches(declared: Method, actual: &http::Method) -> bool {
    let expected = match declared {
        Method::Get => http::Method::GET,
        Method::Head => http::Method::HEAD,
        Method::Options => http::Method::OPTIONS,
        Method::Post => http::Method::POST,
        Method::Put => http::Method::PUT,
        Method::Patch => http::Method::PATCH,
        Method::Delete => http::Method::DELETE,
    };
    actual == expected
}
