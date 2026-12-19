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

pub(super) fn success(id: RequestId, reply: RouteResponse) -> WireResponse {
    let mut response = response(id, StatusCode::OK, reply.body);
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
    let mut response = response(id, status, body);
    if code == ErrorCode::Unauthenticated {
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    }
    response
}

pub(super) fn events(
    id: RequestId,
    frames: impl Stream<Item = Frame> + Send + 'static,
) -> WireResponse {
    let mut response = Response::new(
        StreamBody::new(frames.map(|frame| Ok(BodyFrame::data(encode(frame))))).boxed_unsync(),
    );
    headers(&mut response, id, "text/event-stream");
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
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

fn response(id: RequestId, status: StatusCode, body: Vec<u8>) -> WireResponse {
    let mut response = Response::new(Full::new(Bytes::from(body)).boxed_unsync());
    *response.status_mut() = status;
    headers(&mut response, id, "application/json");
    response
}

fn headers<B>(response: &mut Response<B>, id: RequestId, content_type: &'static str) {
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    response.headers_mut().insert(
        "x-request-id",
        id.to_string()
            .parse()
            .expect("UUID text is a valid header value"),
    );
}
