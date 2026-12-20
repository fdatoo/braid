use crate::{PasswordStarter, identity::totp::TotpService};
use http::{HeaderMap, HeaderValue, Uri, header};
use std::net::SocketAddr;

#[cfg(test)]
mod tests;

/// The trusted browser origin for pre-session password requests.
/// Construct this from operator configuration, never a request header.
pub struct PasswordOrigin {
    origin: HeaderValue,
    https: bool,
    pub(super) totp_issuer: String,
}

impl PasswordOrigin {
    /// Accepts only an HTTPS origin without credentials, path, query or fragment.
    pub fn from_uri(uri: &Uri) -> Option<Self> {
        let authority = uri.authority()?;
        if uri.scheme_str() != Some("https")
            || uri.path() != "/"
            || uri.query().is_some()
            || authority.as_str().contains('@')
            || (authority.as_str() != authority.host()
                && !authority.port_u16().is_some_and(|port| port != 0))
        {
            return None;
        }
        let url = url::Url::parse(&uri.to_string()).ok()?;
        Some(Self {
            origin: HeaderValue::from_str(&url.origin().ascii_serialization()).ok()?,
            https: true,
            totp_issuer: format!("Braid ({})", url.host_str()?.replace(':', "_")),
        })
    }

    /// Derives the HTTP origin advertised for an actual loopback listener.
    pub fn localhost_http(address: SocketAddr) -> Option<Self> {
        if !address.ip().is_loopback() || address.port() == 0 {
            return None;
        }
        Some(Self {
            origin: HeaderValue::from_str(&format!("http://{address}")).ok()?,
            https: false,
            totp_issuer: String::new(),
        })
    }

    pub(super) fn is_https(&self) -> bool {
        self.https
    }

    pub(super) fn accepts(&self, headers: &HeaderMap) -> bool {
        let mut values = headers.get_all(header::ORIGIN).iter();
        values.next() == Some(&self.origin) && values.next().is_none()
    }
}

pub(super) struct PasswordHttp {
    pub(super) origin: PasswordOrigin,
    pub(super) starter: Box<dyn PasswordStarter>,
    pub(super) totp: TotpService,
    pub(super) cookies: super::SessionCookies,
}
