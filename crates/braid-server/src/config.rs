use braid_api::http::{BucketPolicy, PasswordOrigin, RateLimits};
use http::Uri;
use std::{
    fmt,
    num::{NonZeroU16, NonZeroU32},
    path::PathBuf,
};
use toml::{Table, Value};

/// Instance configuration understood by this server.
#[derive(Debug, PartialEq, Eq)]
pub struct Config {
    /// HTTP listener port.
    pub http_port: u16,
    /// Git SSH listener port.
    pub ssh_port: u16,
    /// Whether public sign-up is enabled.
    pub signup_open: bool,
    /// Whether unauthenticated visitors can access public resources.
    pub anonymous_access: bool,
    /// Whether the deployment has opted in to trusting reverse proxy headers.
    pub trust_proxy_headers: bool,
    /// The public ingress serves this instance exclusively over HTTPS.
    pub https_ingress: bool,
    /// Restrict the HTTP upstream to a reverse proxy on this host.
    pub http_loopback_only: bool,
    /// HTTP token bucket policies and per-pool key limit.
    pub http_rate_limits: RateLimits,
    pub(crate) tls: Option<TlsFiles>,
    pub(crate) setup_origin: Option<Uri>,
}

#[derive(PartialEq, Eq)]
pub(crate) struct TlsFiles {
    pub cert: PathBuf,
    pub key: PathBuf,
}

impl fmt::Debug for TlsFiles {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TlsFiles([redacted])")
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            http_port: 7420,
            ssh_port: 2222,
            signup_open: false,
            anonymous_access: false,
            trust_proxy_headers: false,
            https_ingress: false,
            http_loopback_only: false,
            http_rate_limits: RateLimits::default(),
            tls: None,
            setup_origin: None,
        }
    }
}

impl Config {
    /// Parses the supported TOML keys. Omitted keys use secure defaults.
    /// Diagnostics may include a key name or syntax location, never a value.
    pub fn parse(bytes: &[u8]) -> Result<Self, ConfigError> {
        let text = std::str::from_utf8(bytes).map_err(|_| ConfigError::Encoding)?;
        let table: Table = text.parse().map_err(|error: toml::de::Error| {
            let location = error.span().map(|span| span.start);
            ConfigError::Syntax {
                byte_offset: location,
            }
        })?;
        let mut config = Self::default();
        let (mut tls_cert, mut tls_key) = (None, None);
        for (key, value) in table {
            match key.as_str() {
                "http_port" => config.http_port = port("http_port", &value)?,
                "https_ingress" => config.https_ingress = boolean("https_ingress", &value)?,
                "http_loopback_only" => {
                    config.http_loopback_only = boolean("http_loopback_only", &value)?;
                }
                "setup_origin" => config.setup_origin = Some(https_origin(&value)?),
                "ssh_port" => config.ssh_port = port("ssh_port", &value)?,
                "signup_open" => config.signup_open = boolean("signup_open", &value)?,
                "anonymous_access" => {
                    config.anonymous_access = boolean("anonymous_access", &value)?
                }
                "trust_proxy_headers" => {
                    config.trust_proxy_headers = boolean("trust_proxy_headers", &value)?;
                }
                "http_rate_limits" => parse_rate_limits(&value, &mut config.http_rate_limits)?,
                "tls_cert" => tls_cert = Some(file_path("tls_cert", &value)?),
                "tls_key" => tls_key = Some(file_path("tls_key", &value)?),
                // TOML also permits quoted, arbitrary-length key names.
                _ => return Err(ConfigError::UnknownKey(key.chars().take(64).collect())),
            }
        }
        config.tls = match (tls_cert, tls_key) {
            (Some(cert), Some(key)) => Some(TlsFiles { cert, key }),
            (None, None) => None,
            (cert, _) => {
                return Err(ConfigError::InvalidKey {
                    key: if cert.is_none() {
                        "tls_cert"
                    } else {
                        "tls_key"
                    },
                    expected: "a path when TLS is configured",
                });
            }
        };
        if config.https_ingress != config.setup_origin.is_some() {
            return Err(ConfigError::InvalidKey {
                key: "setup_origin",
                expected: "an HTTPS origin when and only when https_ingress is true",
            });
        }
        Ok(config)
    }
}

fn https_origin(value: &Value) -> Result<Uri, ConfigError> {
    value
        .as_str()
        .filter(|value| !value.contains('#'))
        .and_then(|value| value.parse::<Uri>().ok())
        .filter(|uri| PasswordOrigin::from_uri(uri).is_some())
        .ok_or(ConfigError::InvalidKey {
            key: "setup_origin",
            expected: "an HTTPS origin without credentials, path, query or fragment",
        })
}

fn parse_rate_limits(value: &Value, limits: &mut RateLimits) -> Result<(), ConfigError> {
    let table = value.as_table().ok_or(ConfigError::InvalidKey {
        key: "http_rate_limits",
        expected: "a table",
    })?;
    for (key, value) in table {
        let (name, bucket) = match key.as_str() {
            "anonymous" => ("http_rate_limits.anonymous", &mut limits.anonymous),
            "health" => ("http_rate_limits.health", &mut limits.health),
            "read" => ("http_rate_limits.read", &mut limits.read),
            "standard" => ("http_rate_limits.standard", &mut limits.standard),
            "setup" => ("http_rate_limits.setup", &mut limits.setup),
            "sign_in" => ("http_rate_limits.sign_in", &mut limits.sign_in),
            "max_keys_per_pool" => {
                limits.max_keys_per_pool = value
                    .as_integer()
                    .and_then(|n| u16::try_from(n).ok())
                    .and_then(NonZeroU16::new)
                    .ok_or(ConfigError::InvalidKey {
                        key: "http_rate_limits.max_keys_per_pool",
                        expected: "an integer from 1 to 65535",
                    })?;
                continue;
            }
            _ => return Err(unknown_subkey("http_rate_limits", key)),
        };
        parse_bucket(name, value, bucket)?;
    }
    Ok(())
}

fn parse_bucket(
    name: &'static str,
    value: &Value,
    bucket: &mut BucketPolicy,
) -> Result<(), ConfigError> {
    let table = value.as_table().ok_or(ConfigError::InvalidKey {
        key: name,
        expected: "a table with `burst` and/or `per_minute`",
    })?;
    for (key, value) in table {
        let target = match key.as_str() {
            "burst" => &mut bucket.burst,
            "per_minute" => &mut bucket.per_minute,
            _ => return Err(unknown_subkey(name, key)),
        };
        *target = value
            .as_integer()
            .and_then(|n| u32::try_from(n).ok())
            .and_then(NonZeroU32::new)
            .ok_or(ConfigError::InvalidKey {
                key: name,
                expected: "`burst` and `per_minute` integers from 1 to 4294967295",
            })?;
    }
    Ok(())
}

fn unknown_subkey(table: &str, key: &str) -> ConfigError {
    let key: String = key.chars().take(64).collect();
    ConfigError::UnknownKey(format!("{table}.{key}"))
}

fn port(key: &'static str, value: &Value) -> Result<u16, ConfigError> {
    value
        .as_integer()
        .and_then(|port| u16::try_from(port).ok())
        .filter(|&port| port != 0)
        .ok_or(ConfigError::InvalidKey {
            key,
            expected: "an integer from 1 to 65535",
        })
}

fn boolean(key: &'static str, value: &Value) -> Result<bool, ConfigError> {
    value.as_bool().ok_or(ConfigError::InvalidKey {
        key,
        expected: "a boolean",
    })
}

fn file_path(key: &'static str, value: &Value) -> Result<PathBuf, ConfigError> {
    value
        .as_str()
        .filter(|path| !path.is_empty() && !path.contains('\0'))
        .map(PathBuf::from)
        .ok_or(ConfigError::InvalidKey {
            key,
            expected: "a nonempty path",
        })
}

/// A sanitized config diagnostic. The TOML source and parser error are not
/// retained, since a parser error can include the input.
#[derive(Debug)]
pub enum ConfigError {
    /// Input is not UTF-8.
    Encoding,
    /// Input is not valid TOML.
    Syntax {
        /// Byte offset of the problem, when the parser identified one.
        byte_offset: Option<usize>,
    },
    /// A key is not recognized by this version.
    UnknownKey(String),
    /// A recognized key has an invalid value.
    InvalidKey {
        /// The key the operator should fix.
        key: &'static str,
        /// The accepted type or range.
        expected: &'static str,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Encoding => f.write_str("expected UTF-8"),
            Self::Syntax {
                byte_offset: Some(offset),
            } => {
                write!(f, "invalid TOML at byte offset {offset}")
            }
            Self::Syntax { byte_offset: None } => f.write_str("invalid TOML"),
            Self::UnknownKey(key) => write!(f, "unknown config key {key:?}"),
            Self::InvalidKey { key, expected } => {
                write!(f, "config key `{key}` expects {expected}")
            }
        }
    }
}

impl std::error::Error for ConfigError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_recognized_keys_with_the_expected_values_are_accepted() {
        let config = Config::parse(b"ssh_port = 65535\nsignup_open = true\n").unwrap();
        assert_eq!(config.ssh_port, 65535);
        assert!(config.signup_open);
        assert!(!config.anonymous_access);
        assert!(!config.http_loopback_only);
        for (input, key) in [
            (&b"http_loopback_only = 1"[..], "http_loopback_only"),
            (&b"http_port = 0"[..], "http_port"),
            (&b"http_port = -1"[..], "http_port"),
            (&b"ssh_port = 65536"[..], "ssh_port"),
            (&b"anonymous_access = 'hidden'"[..], "anonymous_access"),
            (
                &b"trust_proxy_headers = 'hidden'"[..],
                "trust_proxy_headers",
            ),
            (&b"typo = 'hidden'"[..], "typo"),
        ] {
            let error = Config::parse(input).unwrap_err();
            assert!(error.to_string().contains(key));
            assert!(!error.to_string().contains("hidden"));
            assert!(!format!("{error:?}").contains("hidden"));
        }
    }

    #[test]
    fn malformed_toml_errors_do_not_echo_input() {
        let error = Config::parse(b"ssh_port = 'sensitive\n").unwrap_err();
        assert!(matches!(
            error,
            ConfigError::Syntax {
                byte_offset: Some(_)
            }
        ));
        assert!(!error.to_string().contains("sensitive"));
        assert!(!format!("{error:?}").contains("sensitive"));
    }

    #[test]
    fn setup_origin_must_match_the_trusted_ingress() {
        let config =
            Config::parse(b"https_ingress = true\nsetup_origin = 'https://forge.example:8443/'\n")
                .unwrap();
        assert_eq!(
            config.setup_origin.unwrap().to_string(),
            "https://forge.example:8443/"
        );
        assert!(Config::default().setup_origin.is_none());
        for input in [
            "https_ingress = true",
            "setup_origin = 'https://hidden.example'",
            "https_ingress = true\nsetup_origin = 'http://hidden.example'",
            "https_ingress = true\nsetup_origin = 'https://person@hidden.example'",
            "https_ingress = true\nsetup_origin = 'https://hidden.example:bad'",
            "https_ingress = true\nsetup_origin = 'https://hidden.example:0'",
            "https_ingress = true\nsetup_origin = 'https://hidden.example/path'",
            "https_ingress = true\nsetup_origin = 'https://hidden.example/?query'",
            "https_ingress = true\nsetup_origin = 'https://hidden.example/#fragment'",
        ] {
            let error = Config::parse(input.as_bytes()).unwrap_err().to_string();
            assert!(error.contains("setup_origin"));
            assert!(!error.contains("hidden"));
        }
    }

    #[test]
    fn http_rate_limit_overrides_preserve_unspecified_defaults() {
        let config = Config::parse(
            b"
            [http_rate_limits]
            max_keys_per_pool = 512
            [http_rate_limits.setup]
            burst = 2
            [http_rate_limits.read]
            per_minute = 2400
        ",
        )
        .unwrap();
        let defaults = RateLimits::default();
        let expected = RateLimits {
            max_keys_per_pool: NonZeroU16::new(512).unwrap(),
            setup: BucketPolicy {
                burst: NonZeroU32::new(2).unwrap(),
                ..defaults.setup
            },
            read: BucketPolicy {
                per_minute: NonZeroU32::new(2400).unwrap(),
                ..defaults.read
            },
            ..defaults
        };
        assert_eq!(config.http_rate_limits, expected);
        assert_eq!(
            Config::parse(b"").unwrap().http_rate_limits,
            RateLimits::default()
        );
    }

    #[test]
    fn invalid_rate_limits_fail_without_echoing_values() {
        for (entry, key) in [
            ("http_rate_limits = 'hidden'", "http_rate_limits"),
            (
                "http_rate_limits.max_keys_per_pool = 65536",
                "http_rate_limits.max_keys_per_pool",
            ),
            ("http_rate_limits.setup.burst = 0", "http_rate_limits.setup"),
            (
                "http_rate_limits.sign_in.per_minute = -1",
                "http_rate_limits.sign_in",
            ),
            (
                "http_rate_limits.read.per_minute = 4294967296",
                "http_rate_limits.read",
            ),
            (
                "http_rate_limits.health.burst = 'hidden'",
                "http_rate_limits.health",
            ),
            (
                "http_rate_limits.anonymous.refil = 'hidden'",
                "http_rate_limits.anonymous.refil",
            ),
            ("http_rate_limits.anon = 'hidden'", "http_rate_limits.anon"),
        ] {
            let error = Config::parse(entry.as_bytes()).unwrap_err();
            assert!(error.to_string().contains(key));
            assert!(!format!("{error:?} {error}").contains("hidden"));
        }
    }
}
