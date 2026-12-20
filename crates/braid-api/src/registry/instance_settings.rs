use super::{LoadContext, Loaded, NoBody, Services, load_instance};
use crate::request_meta::{AuthorizedRequest, Version};
use braid_db::{Db, DbError, InstanceSettings, Mutation, Request, Versioned};
use braid_types::ErrorCode;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    net::{IpAddr, Ipv6Addr},
    num::NonZeroU16,
};
use url::{Host, Url};

const INVALID: ErrorCode = ErrorCode::InvalidRequest;
const MAX_ORIGIN_BYTES: usize = 2048;
const MAX_HOST_BYTES: usize = 253;

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct InstanceAddresses {
    /// HTTPS origin (or loopback HTTP), without a deployment path.
    #[schemars(length(min = 1, max = MAX_ORIGIN_BYTES))]
    public_url: String,
    /// DNS name or IP address, without a scheme, port or user.
    #[schemars(length(min = 1, max = MAX_HOST_BYTES + 1))]
    ssh_host: String,
    #[schemars(schema_with = "ssh_port_schema")]
    ssh_port: NonZeroU16,
    /// A different hostname for user content, or null for the sandbox fallback.
    #[schemars(length(min = 1, max = MAX_ORIGIN_BYTES))]
    content_origin: Option<String>,
}

fn ssh_port_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({ "type": "integer", "minimum": 1, "maximum": u16::MAX })
}

impl InstanceAddresses {
    pub(super) const BODY_CAP: usize = 32 * 1024;

    fn validate(self) -> Result<InstanceSettings, ErrorCode> {
        let (public_url, public_host) = origin(&self.public_url).ok_or(INVALID)?;
        let ssh_host = ssh_host(&self.ssh_host).ok_or(INVALID)?;
        let content_origin = self
            .content_origin
            .map(|input| {
                let (origin, host) = origin(&input).ok_or(INVALID)?;
                (host != public_host).then_some(origin).ok_or(INVALID)
            })
            .transpose()?;
        Ok(InstanceSettings {
            public_url,
            ssh_host,
            ssh_port: self.ssh_port,
            content_origin,
        })
    }
}

fn origin(input: &str) -> Option<(String, Host<String>)> {
    let (scheme, authority) = input.split_once("://")?;
    let authority = authority.strip_suffix('/').unwrap_or(authority);
    // Inspect the original spelling before the URL parser can normalize
    // credentials, a path or escaped delimiters out of the input.
    if !(scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
        || input.len() > MAX_ORIGIN_BYTES
        || authority.is_empty()
        || authority.ends_with(':')
        || authority
            .bytes()
            .any(|b| !b.is_ascii_graphic() || b"/?#@%\\".contains(&b))
    {
        return None;
    }
    let url = Url::parse(input).ok()?;
    let host = match url.host()? {
        Host::Domain(name) => Host::Domain(dns_name(name)?),
        Host::Ipv4(ip) => Host::Ipv4(ip),
        Host::Ipv6(ip) => Host::Ipv6(ip),
    };
    let loopback = match &host {
        Host::Domain(name) => name == "localhost",
        Host::Ipv4(ip) => ip.is_loopback(),
        Host::Ipv6(ip) => ip.is_loopback(),
    };
    let scheme = url.scheme();
    if !(scheme == "https" || scheme == "http" && loopback) || url.port() == Some(0) {
        return None;
    }
    let mut canonical = format!("{scheme}://{host}");
    if let Some(port) = url.port() {
        canonical.push(':');
        canonical.push_str(&port.to_string());
    }
    Some((canonical, host))
}

fn ssh_host(input: &str) -> Option<String> {
    if let Ok(ip) = input.parse::<IpAddr>() {
        return Some(ip.to_string());
    }
    if let Some(inner) = input
        .strip_prefix('[')
        .and_then(|input| input.strip_suffix(']'))
    {
        return inner.parse::<Ipv6Addr>().ok().map(|ip| ip.to_string());
    }
    dns_name(input)
}

fn dns_name(input: &str) -> Option<String> {
    let name = input.strip_suffix('.').unwrap_or(input);
    (name.len() <= MAX_HOST_BYTES
        && name.split('.').all(|label| {
            let bytes = label.as_bytes();
            bytes.len() <= 63
                && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
                && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
                && bytes
                    .iter()
                    .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
        }))
    .then(|| name.to_ascii_lowercase())
}

#[derive(Serialize, JsonSchema)]
pub(super) struct InstanceSettingsView {
    /// Exact decimal version. Use "0" in If-Match before the first save.
    version: String,
    addresses: Option<InstanceAddresses>,
    reachability: InstanceReachability,
    runners: SetupProvisioning,
    agents: SetupProvisioning,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum InstanceReachability {
    NotConfigured,
    NotChecked,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum SetupProvisioning {
    Waiting,
}

impl From<Option<Versioned<InstanceSettings>>> for InstanceSettingsView {
    fn from(settings: Option<Versioned<InstanceSettings>>) -> Self {
        let (version, addresses, reachability) = match settings {
            Some(Versioned { version, value }) => (
                version,
                Some(InstanceAddresses {
                    public_url: value.public_url,
                    ssh_host: value.ssh_host,
                    ssh_port: value.ssh_port,
                    content_origin: value.content_origin,
                }),
                InstanceReachability::NotChecked,
            ),
            None => (0, None, InstanceReachability::NotConfigured),
        };
        Self {
            version: version.to_string(),
            addresses,
            reachability,
            // There is no runner or agent provisioning step in this slice.
            runners: SetupProvisioning::Waiting,
            agents: SetupProvisioning::Waiting,
        }
    }
}

pub(super) async fn load_for_save(
    services: &Services<'_, impl Db>,
    ctx: &LoadContext<'_>,
    _body: &InstanceAddresses,
) -> Result<Option<Loaded<'static, ()>>, ErrorCode> {
    load_instance(services, ctx, &NoBody).await
}

pub(super) async fn read(
    services: &Services<'_, impl Db>,
    _request: &AuthorizedRequest<'_>,
    _instance: (),
    _body: NoBody,
) -> Result<InstanceSettingsView, ErrorCode> {
    Ok(services
        .db
        .instance_settings()
        .await
        .map_err(db_error)?
        .into())
}

pub(super) async fn save(
    services: &Services<'_, impl Db>,
    request: &AuthorizedRequest<'_>,
    _instance: (),
    body: InstanceAddresses,
) -> Result<InstanceSettingsView, ErrorCode> {
    let settings = body.validate()?;
    let current = request
        .metadata
        .web_session
        .ok_or(ErrorCode::Unauthenticated)?;
    let expected = request.metadata.if_match.map(Version::get).ok_or(INVALID)?;
    let committed = services
        .db
        .set_instance_settings(
            Mutation {
                actor: request.actor.clone(),
                request: Request {
                    id: request.metadata.id,
                },
            },
            current,
            (expected != 0).then_some(expected),
            settings.clone(),
        )
        .await
        .map_err(db_error)?;
    Ok(Some(Versioned {
        version: committed.value,
        value: settings,
    })
    .into())
}

fn db_error(error: DbError) -> ErrorCode {
    match error {
        DbError::Conflict => ErrorCode::Conflict,
        DbError::AuthenticationRejected => ErrorCode::Unauthenticated,
        DbError::Storage(_) | DbError::CommitUnknown(_) => ErrorCode::Unavailable,
        _ => ErrorCode::Internal,
    }
}

#[cfg(test)]
const VALID: &str =
    r#"{"public_url":"https://forge.example","ssh_host":"forge.example","ssh_port":22}"#;

#[cfg(test)]
pub(super) fn read_fixture(actor: &braid_types::Actor) -> super::Replay<'_> {
    fixture(actor, b"", None)
}

#[cfg(test)]
pub(super) fn save_fixture(actor: &braid_types::Actor) -> super::Replay<'_> {
    fixture(actor, VALID.as_bytes(), Some(Version::new(0)))
}

#[cfg(test)]
fn fixture<'a>(
    actor: &'a braid_types::Actor,
    body: &'static [u8],
    if_match: Option<Version>,
) -> super::Replay<'a> {
    use super::{CsrfProof, Principal, Replay, Resource, Target, tests};
    let mut request = tests::request(actor, &[], body, CsrfProof::Verified);
    let principal = actor.principal_user().map(|user| Principal {
        user,
        instance_admin: true,
    });
    request.context.principal = principal;
    request.metadata.if_match = if_match;
    request.metadata.web_session = Some(tests::BROWSER_SESSION.parse().unwrap());
    Replay {
        request,
        resource: Resource {
            principal,
            ..Resource::new(Target::Instance)
        },
        visibility: None,
        database: tests::DatabaseFixture::Claimed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_ambiguous_origins_and_canonicalizes_supported_addresses() {
        for invalid in [
            "forge.example",
            "https:/forge.example",
            " https://forge.example",
            "https://forge.example:0",
            "https://forge.example:",
            "https://forge.example:65536",
            "https://@forge.example",
            "https://person:secret@forge.example",
            "https://forge.example/extra/..",
            "https://forge.example//",
            "https://forge.example/?",
            "https://forge.example/#",
            "https://forge.example\\",
            "https://%66orge.example",
            "https://forge..example",
            "http://forge.example",
            "http://192.168.1.1",
            "ssh://forge.example",
        ] {
            assert!(origin(invalid).is_none(), "{invalid}");
        }
        for (input, expected) in [
            ("HTTPS://Forge.example.:443/", "https://forge.example"),
            ("https://10.0.0.2:8443", "https://10.0.0.2:8443"),
            ("http://LOCALHOST:7420/", "http://localhost:7420"),
            ("http://[0:0:0:0:0:0:0:1]:7420/", "http://[::1]:7420"),
            ("http://127.0.0.1:7420", "http://127.0.0.1:7420"),
        ] {
            assert_eq!(origin(input).unwrap().0, expected);
        }
        for (input, expected) in [
            ("SSH.example.", "ssh.example"),
            ("192.0.2.1", "192.0.2.1"),
            ("[2001:0db8::1]", "2001:db8::1"),
            ("2001:0db8::1", "2001:db8::1"),
        ] {
            assert_eq!(ssh_host(input).as_deref(), Some(expected));
        }
        for invalid in [
            "",
            ".",
            "ssh.example..",
            "git@ssh.example",
            "ssh.example:22",
            "[::1]:22",
            " ssh.example",
            "-ssh.example",
            "ssh_.example",
            "ssh.example/",
        ] {
            assert!(ssh_host(invalid).is_none(), "{invalid}");
        }
        assert!(ssh_host(&format!("{}.example", "a".repeat(64))).is_none());
    }

    #[test]
    fn content_requires_a_second_hostname_even_with_a_different_port() {
        let addresses = InstanceAddresses {
            public_url: "https://forge.example".into(),
            ssh_host: "forge.example".into(),
            ssh_port: NonZeroU16::new(22).unwrap(),
            content_origin: Some("https://FORGE.example.:8443".into()),
        };
        assert_eq!(addresses.validate(), Err(INVALID));
    }
}
