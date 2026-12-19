use braid_db::PageLimit;
use braid_types::ErrorCode;
use http::{HeaderMap, HeaderValue, header};
use serde::Serialize;
use std::{borrow::Cow, fmt};

/// Default size of a cursor page.
pub const DEFAULT_PAGE_SIZE: u16 = 50;
/// Largest page a list route can request or return.
pub const MAX_PAGE_SIZE: u16 = PageLimit::MAX;
/// Maximum decoded size of a cursor in bytes.
pub const MAX_CURSOR_BYTES: usize = 512;
/// Maximum size of an idempotency key in bytes.
pub const MAX_IDEMPOTENCY_KEY_BYTES: usize = 128;

const INVALID: ErrorCode = ErrorCode::InvalidRequest;

/// A version obtained from a strong decimal `If-Match` entity-tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Version(u64);

impl Version {
    /// Version to compare with the live state in the committing operation.
    pub fn get(self) -> u64 {
        self.0
    }
}

/// A caller-supplied retry key, not a credential. The committing operation
/// must scope it to the actor and operation and handle retries atomically.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct IdempotencyKey<'a>(&'a str);

impl<'a> IdempotencyKey<'a> {
    /// The exact, case-sensitive key.
    pub fn as_str(self) -> &'a str {
        self.0
    }
}

impl fmt::Debug for IdempotencyKey<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("IdempotencyKey([redacted])")
    }
}

/// The bounded list window requested by the client.
pub struct PageRequest<'a> {
    limit: PageLimit,
    cursor: Option<Cow<'a, str>>,
}

impl PageRequest<'_> {
    /// Maximum number of rows to return.
    pub fn limit(&self) -> PageLimit {
        self.limit
    }

    /// Opaque continuation cursor. The loader must validate its domain
    /// meaning and apply live visibility to every returned row.
    pub fn cursor(&self) -> Option<&str> {
        self.cursor.as_deref()
    }

    /// Build a page after selecting rows in the domain's stable order.
    /// A cursor is supplied only if there are more matching rows.
    pub fn finish<T>(
        &self,
        items: Vec<T>,
        next_cursor: Option<String>,
    ) -> Result<Page<T>, ErrorCode> {
        if items.len() > usize::from(self.limit.get())
            || next_cursor.as_deref().is_some_and(|s| !valid_cursor(s))
        {
            return Err(ErrorCode::Internal);
        }
        Ok(Page { items, next_cursor })
    }
}

/// A bounded list response. `next_cursor` is `null` at the end of the list.
#[derive(Serialize)]
pub struct Page<T> {
    items: Vec<T>,
    next_cursor: Option<String>,
}

pub(super) fn idempotency_key(
    headers: &HeaderMap,
) -> Result<Option<IdempotencyKey<'_>>, ErrorCode> {
    let Some(key) = unique_header(headers, &header::HeaderName::from_static("idempotency-key"))?
    else {
        return Ok(None);
    };
    let key = key.to_str().map_err(|_| INVALID)?;
    if key.is_empty()
        || key.len() > MAX_IDEMPOTENCY_KEY_BYTES
        || !key.bytes().all(|b| b.is_ascii_graphic() && b != b',')
    {
        return Err(INVALID);
    }
    Ok(Some(IdempotencyKey(key)))
}

pub(super) fn if_match(headers: &HeaderMap) -> Result<Version, ErrorCode> {
    let tag = unique_header(headers, &header::IF_MATCH)?
        .ok_or(INVALID)?
        .as_bytes();
    let value = tag
        .strip_prefix(b"\"")
        .and_then(|t| t.strip_suffix(b"\""))
        .ok_or(INVALID)?;
    if value.len() > 20
        || value.is_empty()
        || (value.len() > 1 && value[0] == b'0')
        || !value.iter().all(u8::is_ascii_digit)
    {
        return Err(INVALID);
    }
    let value = str::from_utf8(value).map_err(|_| INVALID)?;
    Ok(Version(value.parse().map_err(|_| INVALID)?))
}

pub(super) fn is_json(headers: &HeaderMap) -> Result<(), ErrorCode> {
    let value = unique_header(headers, &header::CONTENT_TYPE)?.ok_or(INVALID)?;
    let mut parts = value.to_str().map_err(|_| INVALID)?.split(';');
    if !parts
        .next()
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("application/json"))
    {
        return Err(INVALID);
    }
    match parts.next() {
        None => Ok(()),
        Some(encoding)
            if encoding.trim().eq_ignore_ascii_case("charset=utf-8") && parts.next().is_none() =>
        {
            Ok(())
        }
        Some(_) => Err(INVALID),
    }
}

fn unique_header<'a>(
    headers: &'a HeaderMap,
    name: &header::HeaderName,
) -> Result<Option<&'a HeaderValue>, ErrorCode> {
    let mut values = headers.get_all(name).into_iter();
    let first = values.next();
    if values.next().is_some() {
        return Err(INVALID);
    }
    Ok(first)
}

pub(super) fn page_request(query: &str) -> Result<PageRequest<'_>, ErrorCode> {
    let mut limit = None;
    let mut cursor = None;
    for field in query.split('&').filter(|field| !field.is_empty()) {
        let (key, value) = field.split_once('=').unwrap_or((field, ""));
        match decode(key, true)?.as_ref() {
            "limit" => {
                let value = decode(value, true)?;
                if limit.is_some() || value.len() > 3 || !value.bytes().all(|b| b.is_ascii_digit())
                {
                    return Err(INVALID);
                }
                limit = Some(
                    value
                        .parse::<u16>()
                        .ok()
                        .and_then(PageLimit::new)
                        .ok_or(INVALID)?,
                );
            }
            "cursor" => {
                if cursor.is_some() || value.len() > 3 * MAX_CURSOR_BYTES {
                    return Err(INVALID);
                }
                let value = decode(value, true)?;
                if !valid_cursor(&value) {
                    return Err(INVALID);
                }
                cursor = Some(value);
            }
            _ => {}
        }
    }
    Ok(PageRequest {
        limit: limit
            .unwrap_or_else(|| PageLimit::new(DEFAULT_PAGE_SIZE).expect("valid default page size")),
        cursor,
    })
}

fn valid_cursor(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_CURSOR_BYTES && !s.bytes().any(|b| b.is_ascii_control())
}

pub(super) fn decode(raw: &str, plus_as_space: bool) -> Result<Cow<'_, str>, ErrorCode> {
    let Some(start) = raw
        .bytes()
        .position(|b| b == b'%' || (plus_as_space && b == b'+'))
    else {
        return Ok(Cow::Borrowed(raw));
    };
    let mut decoded = Vec::with_capacity(raw.len());
    decoded.extend_from_slice(&raw.as_bytes()[..start]);
    let mut bytes = raw.bytes().skip(start);
    while let Some(byte) = bytes.next() {
        decoded.push(match byte {
            b'%' => {
                let hi = bytes.next().and_then(hex_digit).ok_or(INVALID)?;
                let lo = bytes.next().and_then(hex_digit).ok_or(INVALID)?;
                (hi << 4) | lo
            }
            b'+' if plus_as_space => b' ',
            _ => byte,
        });
    }
    String::from_utf8(decoded)
        .map(Cow::Owned)
        .map_err(|_| INVALID)
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}
