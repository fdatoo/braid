//! Startup configuration and wiring for the Braid executable.

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod admin_flags;
mod args;
mod config;
mod password;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod serve;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod startup;
mod web;

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use admin_flags::admin_flags;
pub use args::{Command, FlagsCommand, ServeOptions, UsageError};
pub use config::{Config, ConfigError};
pub use password::PasswordService;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use serve::serve;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use startup::{
    Bootstrap, BootstrapError, FileKeyring, InstanceKeys, Keyring, Layout, bootstrap,
};
pub use web::web_app;
