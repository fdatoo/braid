use crate::RequestId;
use serde::{Deserialize, Serialize};
use std::{error::Error, fmt};

/// Machine-readable API error codes. The JSON spellings are stable.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "api-schema", derive(schemars::JsonSchema))]
pub enum ErrorCode {
    /// The request did not pass input validation.
    #[serde(rename = "invalid_request")]
    InvalidRequest,
    /// Authentication is required or the credential was not accepted.
    #[serde(rename = "unauthenticated")]
    Unauthenticated,
    /// The caller can see the resource but is not allowed to act on it.
    #[serde(rename = "forbidden")]
    Forbidden,
    /// The resource does not exist or is not visible to the caller.
    #[serde(rename = "not_found")]
    NotFound,
    /// The request conflicts with current resource state.
    #[serde(rename = "conflict")]
    Conflict,
    /// The request body exceeds its limit.
    #[serde(rename = "payload_too_large")]
    PayloadTooLarge,
    /// The parsed request headers exceed the API's size or count limit.
    #[serde(rename = "headers_too_large")]
    HeadersTooLarge,
    /// The caller exceeded a rate limit.
    #[serde(rename = "rate_limited")]
    RateLimited,
    /// The request exceeded its deadline.
    #[serde(rename = "deadline_exceeded")]
    DeadlineExceeded,
    /// The service cannot handle the request at present.
    #[serde(rename = "unavailable")]
    Unavailable,
    /// The service encountered an unexpected failure.
    #[serde(rename = "internal")]
    Internal,
}

/// Public error body. Keep internal diagnostics in logs keyed by request ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "api-schema", derive(schemars::JsonSchema))]
pub struct ApiError {
    /// Stable code for clients to branch on.
    pub code: ErrorCode,
    /// Human-facing message, safe to send to the requesting client.
    pub message: String,
    /// Correlates the error with logs and audit entries.
    pub request_id: RequestId,
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (request {})", self.message, self.request_id)
    }
}

impl Error for ApiError {}
