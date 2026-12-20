use crate::{
    registry::PageFilter,
    request_meta::{DEFAULT_PAGE_SIZE, IdempotencyKey, MAX_CURSOR_BYTES, PageRequest, Version},
};
use braid_db::{OutboxSeq, PageLimit, WebSessionClient};
use braid_outbox::live::Cursor;
use braid_types::ErrorCode;
use http::{HeaderMap, HeaderValue, header, uri::Authority};
use std::{borrow::Cow, net::IpAddr};

const INVALID: ErrorCode = ErrorCode::InvalidRequest;

pub(super) fn device_description(headers: &HeaderMap) -> Option<&str> {
    // This is display text, not a requirement for authentication. Ignore
    // ambiguous or non-UTF-8 values rather than rejecting sign-in.
    let value = unique_header(headers, &header::USER_AGENT).ok()??;
    let description = str::from_utf8(value.as_bytes()).ok()?;
    Some(&description[..description.floor_char_boundary(WebSessionClient::MAX_DEVICE_BYTES)])
}

pub(super) fn event_cursor(headers: &HeaderMap) -> Result<Cursor, ErrorCode> {
    let Some(value) = unique_header(headers, &header::HeaderName::from_static("last-event-id"))?
    else {
        return Ok(Cursor::Fresh);
    };
    let text = value.to_str().map_err(|_| INVALID)?;
    if text == "0" {
        return Ok(Cursor::After(None));
    }
    if text.len() > 19 || text.starts_with('0') || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(INVALID);
    }
    let seq = text.parse().ok().and_then(OutboxSeq::new).ok_or(INVALID)?;
    Ok(Cursor::After(Some(seq)))
}

pub(super) fn localhost_host(headers: &HeaderMap) -> bool {
    let Ok(Some(host)) = unique_header(headers, &header::HOST) else {
        return false;
    };
    let Ok(authority) = Authority::try_from(host.as_bytes()) else {
        return false;
    };
    if authority.as_str().contains('@') {
        return false;
    }
    let host = authority.host();
    host.eq_ignore_ascii_case("localhost")
        || host
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

pub(super) fn idempotency_key(
    headers: &HeaderMap,
) -> Result<Option<IdempotencyKey<'_>>, ErrorCode> {
    let Some(key) = unique_header(headers, &header::HeaderName::from_static("idempotency-key"))?
    else {
        return Ok(None);
    };
    Ok(Some(
        IdempotencyKey::new(key.to_str().map_err(|_| INVALID)?).ok_or(INVALID)?,
    ))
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
    Ok(Version::new(value.parse().map_err(|_| INVALID)?))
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

pub(super) fn page_request<'a>(
    query: &'a str,
    allowed: &[PageFilter],
) -> Result<PageRequest<'a>, ErrorCode> {
    let mut limit = None;
    let mut cursor = None;
    let mut filters = Vec::new();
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
                cursor = Some(decode(value, true)?);
            }
            name if !allowed.is_empty() => {
                let name = allowed
                    .iter()
                    .find(|filter| filter.name == name)
                    .ok_or(INVALID)?
                    .name;
                if filters.iter().any(|&(key, _)| key == name) {
                    return Err(INVALID);
                }
                filters.push((name, decode(value, true)?));
            }
            _ => {}
        }
    }
    PageRequest::new(
        limit
            .unwrap_or_else(|| PageLimit::new(DEFAULT_PAGE_SIZE).expect("valid default page size")),
        cursor,
    )
    .map(|page| page.with_filters(filters))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ad_4_device_description_bounds_utf8_and_ignores_ambiguous_values() {
        let mut headers = HeaderMap::new();
        let prefix = "x".repeat(WebSessionClient::MAX_DEVICE_BYTES - 1);
        let long = format!("{prefix}界");
        headers.insert(
            header::USER_AGENT,
            HeaderValue::from_bytes(long.as_bytes()).unwrap(),
        );
        assert_eq!(device_description(&headers), Some(prefix.as_str()));
        headers.append(
            header::USER_AGENT,
            HeaderValue::from_static("Other browser"),
        );
        assert_eq!(device_description(&headers), None);
        headers.insert(
            header::USER_AGENT,
            HeaderValue::from_bytes(&[0xff]).unwrap(),
        );
        assert_eq!(device_description(&headers), None);
    }
}
