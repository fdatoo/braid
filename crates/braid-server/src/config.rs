use std::fmt;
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
}

impl Default for Config {
    fn default() -> Self {
        Self {
            http_port: 7420,
            ssh_port: 2222,
            signup_open: false,
            anonymous_access: false,
            trust_proxy_headers: false,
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
        for (key, value) in table {
            match key.as_str() {
                "http_port" => config.http_port = port("http_port", &value)?,
                "ssh_port" => config.ssh_port = port("ssh_port", &value)?,
                "signup_open" => config.signup_open = boolean("signup_open", &value)?,
                "anonymous_access" => {
                    config.anonymous_access = boolean("anonymous_access", &value)?
                }
                "trust_proxy_headers" => {
                    config.trust_proxy_headers = boolean("trust_proxy_headers", &value)?;
                }
                // TOML also permits quoted, arbitrary-length key names.
                _ => return Err(ConfigError::UnknownKey(key.chars().take(64).collect())),
            }
        }
        Ok(config)
    }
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
        for (input, key) in [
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
}
