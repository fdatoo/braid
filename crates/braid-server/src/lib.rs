//! Startup configuration and wiring for the Braid executable.

mod args;
mod config;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod startup;

pub use args::{Command, ServeOptions, UsageError};
pub use config::{Config, ConfigError};
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use startup::{
    Bootstrap, BootstrapError, FileKeyring, InstanceKeys, Keyring, Layout, bootstrap,
};
