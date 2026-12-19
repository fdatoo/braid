use super::limits::RetryAfter;
use crate::RouteResponse;
use braid_types::{ApiError, ErrorCode, RequestId};
use bytes::Bytes;
use http::{HeaderValue, Response, StatusCode, header};
use http_body_util::Full;

pub(super) type WireResponse = Response<Full<Bytes>>;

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

fn response(id: RequestId, status: StatusCode, body: Vec<u8>) -> WireResponse {
    let mut response = Response::new(Full::new(Bytes::from(body)));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response.headers_mut().insert(
        "x-request-id",
        id.to_string()
            .parse()
            .expect("UUID text is a valid header value"),
    );
    response
}
