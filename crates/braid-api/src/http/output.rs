use super::limits::RetryAfter;
use crate::RouteResponse;
use crate::events::{EventKind, EventPayload, RefetchReason};
use braid_outbox::live::Frame;
use braid_types::{ApiError, ErrorCode, RequestId};
use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use http::{HeaderValue, Response, StatusCode, header};
use http_body_util::{BodyExt, Full, StreamBody, combinators::UnsyncBoxBody};
use hyper::body::Frame as BodyFrame;
use std::convert::Infallible;

pub(super) type WireResponse = Response<UnsyncBoxBody<Bytes, Infallible>>;

// Solid uses inline styles for component layout. Script has no inline, eval,
// nonce or third-party allowances in either release or development.
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
    img-src 'self' data:; font-src 'self'; connect-src 'self'; base-uri 'none'; \
    frame-ancestors 'none'; form-action 'self'";

pub(super) fn success(reply: RouteResponse) -> WireResponse {
    let mut response = json(StatusCode::OK, reply.body);
    if let Some(cookie) = reply.session {
        cookie.apply(response.headers_mut());
    }
    response
}

pub(super) fn rate_limited(id: RequestId, RetryAfter(seconds): RetryAfter) -> WireResponse {
    let mut response = error(id, ErrorCode::RateLimited);
    response.headers_mut().insert(
        header::RETRY_AFTER,
        seconds
            .to_string()
            .parse()
            .expect("decimal delay is a header value"),
    );
    response
}

pub(super) fn error(id: RequestId, code: ErrorCode) -> WireResponse {
    let (status, message) = match code {
        ErrorCode::InvalidRequest => (StatusCode::BAD_REQUEST, "The request is invalid."),
        ErrorCode::Unauthenticated => (StatusCode::UNAUTHORIZED, "Sign in to continue."),
        ErrorCode::Forbidden => (StatusCode::FORBIDDEN, "You are not allowed to do that."),
        ErrorCode::NotFound => (
            StatusCode::NOT_FOUND,
            "The requested resource was not found.",
        ),
        ErrorCode::Conflict => (
            StatusCode::CONFLICT,
            "The resource has changed. Refresh and try again.",
        ),
        ErrorCode::PayloadTooLarge => (
            StatusCode::PAYLOAD_TOO_LARGE,
            "The request body is too large.",
        ),
        ErrorCode::HeadersTooLarge => (
            StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE,
            "The request headers are too large.",
        ),
        ErrorCode::RateLimited => (StatusCode::TOO_MANY_REQUESTS, "Too many requests."),
        ErrorCode::DeadlineExceeded => (StatusCode::REQUEST_TIMEOUT, "The request took too long."),
        ErrorCode::Unavailable => (
            StatusCode::SERVICE_UNAVAILABLE,
            "The service is temporarily unavailable.",
        ),
        _ => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "An unexpected error occurred.",
        ),
    };
    // ApiError consists of a unit enum, a string and a UUID, so serde_json's
    // Vec serializer cannot fail on its data.
    let body = serde_json::to_vec(&ApiError {
        code,
        message: message.into(),
        request_id: id,
    })
    .expect("ApiError always serializes to JSON");
    let mut response = json(status, body);
    if code == ErrorCode::Unauthenticated {
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    }
    response
}

pub(super) fn events(frames: impl Stream<Item = Frame> + Send + 'static) -> WireResponse {
    let mut response = Response::new(
        StreamBody::new(frames.map(|frame| Ok(BodyFrame::data(encode(frame))))).boxed_unsync(),
    );
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    response
        .headers_mut()
        .insert("x-accel-buffering", HeaderValue::from_static("no"));
    response
}

fn encode(frame: Frame) -> Bytes {
    let (name, id, data) = match frame {
        Frame::Ready { id, baseline } => (
            "stream",
            baseline.map_or(0, |seq| seq.get()),
            EventPayload::Stream {
                stream_id: id.into(),
            },
        ),
        Frame::Change { user, seq } => (
            "change",
            seq.get(),
            EventPayload::Change {
                resource_key: format!("account:{user}"),
                kind: EventKind::AccountChanged,
                sequence: seq.get().to_string(),
            },
        ),
        Frame::Refetch { after } => (
            "refetch",
            after.get(),
            EventPayload::Refetch {
                reason: RefetchReason::CursorExpired,
            },
        ),
        Frame::Heartbeat => return Bytes::from_static(b": heartbeat\n\n"),
    };
    let data = serde_json::to_string(&data).expect("event payload always serializes to JSON");
    Bytes::from(format!("id: {id}\nevent: {name}\ndata: {data}\n\n"))
}

fn json(status: StatusCode, body: Vec<u8>) -> WireResponse {
    let mut response = Response::new(Full::new(Bytes::from(body)).boxed_unsync());
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

pub(super) fn finish(response: &mut WireResponse, id: RequestId, https_ingress: bool) {
    let headers = response.headers_mut();
    headers.insert(
        "x-request-id",
        id.to_string()
            .parse()
            .expect("UUID text is a valid header value"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    if https_ingress {
        headers.insert(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=31536000"),
        );
    }
    headers
        .entry(header::CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
}
