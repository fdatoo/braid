use braid_types::flags::Flag;
use std::{
    ffi::OsString,
    fmt,
    path::{Path, PathBuf},
};

/// A complete invocation of the Braid executable.
pub enum Command {
    /// Report the compiled version.
    Version,
    /// Start the forge with these explicit paths.
    Serve(ServeOptions),
    /// List pending database migrations without applying them.
    UpgradePlan {
        /// The operator-supplied data root.
        data: PathBuf,
    },
    /// Print committed audit entries from this local data root.
    AdminAudit(PathBuf),
    /// Manage declared feature flags on a stopped instance.
    AdminFlags {
        /// The operator-supplied data root.
        data: PathBuf,
        /// The requested operation.
        command: FlagsCommand,
    },
}

/// Local feature flag operation, validated before opening the data root.
pub enum FlagsCommand {
    /// List the registry and current settings.
    List,
    /// Store an override for one declared flag.
    Set {
        /// Flag to override.
        flag: Flag,
        /// Desired state.
        enabled: bool,
    },
}

impl Command {
    /// Parses arguments after the executable name, without filesystem access.
    pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Self, UsageError> {
        let mut args = args.into_iter();
        match args.next().as_deref().and_then(|arg| arg.to_str()) {
            Some("--version") if args.next().is_none() => Ok(Self::Version),
            Some("serve") => Self::parse_serve(args),
            Some("upgrade") => Self::parse_upgrade(args),
            Some("admin") => Self::parse_admin(args),
            _ => Err(UsageError("expected --version, serve, upgrade, or admin")),
        }
    }

    fn parse_serve(mut args: impl Iterator<Item = OsString>) -> Result<Self, UsageError> {
        let (mut data, mut config) = (None, None);
        while let Some(arg) = args.next() {
            let (slot, missing, duplicate) = match arg.to_str() {
                Some("--data") => (
                    &mut data,
                    "--data requires a path",
                    "--data was given twice",
                ),
                Some("--config") => (
                    &mut config,
                    "--config requires a path",
                    "--config was given twice",
                ),
                _ => return Err(UsageError("unknown option for serve")),
            };
            if slot.is_some() {
                return Err(UsageError(duplicate));
            }
            *slot = Some(path_arg(&mut args, missing)?);
        }
        let data = data.ok_or(UsageError("serve requires --data"))?;
        Ok(Self::Serve(ServeOptions { data, config }))
    }

    fn parse_upgrade(mut args: impl Iterator<Item = OsString>) -> Result<Self, UsageError> {
        let (mut plan, mut data) = (false, None);
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--plan") if plan => return Err(UsageError("--plan was given twice")),
                Some("--plan") => plan = true,
                Some("--data") if data.is_some() => {
                    return Err(UsageError("--data was given twice"));
                }
                Some("--data") => data = Some(path_arg(&mut args, "--data requires a path")?),
                _ => return Err(UsageError("unknown option for upgrade")),
            }
        }
        if !plan {
            return Err(UsageError("upgrade requires --plan"));
        }
        let data = data.ok_or(UsageError("upgrade requires --data"))?;
        Ok(Self::UpgradePlan { data })
    }

    fn parse_admin(mut args: impl Iterator<Item = OsString>) -> Result<Self, UsageError> {
        match args.next().as_deref().and_then(|arg| arg.to_str()) {
            Some("audit") => Ok(Self::AdminAudit(admin_data(args)?)),
            Some("flags") => {
                let command = match args.next().as_deref().and_then(|arg| arg.to_str()) {
                    Some("list") => FlagsCommand::List,
                    Some("set") => {
                        let flag = args
                            .next()
                            .as_deref()
                            .and_then(|arg| arg.to_str())
                            .and_then(Flag::from_name)
                            .ok_or(UsageError("unknown feature flag"))?;
                        let enabled = match args.next().as_deref().and_then(|arg| arg.to_str()) {
                            Some("on") => true,
                            Some("off") => false,
                            _ => return Err(UsageError("flag state must be on or off")),
                        };
                        FlagsCommand::Set { flag, enabled }
                    }
                    _ => return Err(UsageError("expected admin flags list or set")),
                };
                Ok(Self::AdminFlags {
                    command,
                    data: admin_data(args)?,
                })
            }
            _ => Err(UsageError("expected admin audit or admin flags")),
        }
    }
}

fn admin_data(mut args: impl Iterator<Item = OsString>) -> Result<PathBuf, UsageError> {
    if args.next().as_deref().and_then(|arg| arg.to_str()) != Some("--data") {
        return Err(UsageError("admin requires --data"));
    }
    let data = path_arg(&mut args, "--data requires a path")?;
    if args.next().is_some() {
        return Err(UsageError("unexpected argument for admin"));
    }
    Ok(data)
}

fn path_arg(
    args: &mut impl Iterator<Item = OsString>,
    missing: &'static str,
) -> Result<PathBuf, UsageError> {
    args.next()
        .filter(|v| !v.is_empty() && !v.as_encoded_bytes().starts_with(b"-"))
        .map(PathBuf::from)
        .ok_or(UsageError(missing))
}

/// Local paths supplied to `braid serve`.
pub struct ServeOptions {
    data: PathBuf,
    config: Option<PathBuf>,
}

impl ServeOptions {
    /// Uses `braid.toml` under the given data root.
    pub fn new(data: PathBuf) -> Self {
        Self { data, config: None }
    }

    /// Uses the given config file instead of the one under the data root.
    pub fn with_config(mut self, config: PathBuf) -> Self {
        self.config = Some(config);
        self
    }

    /// Returns the operator-supplied data root.
    pub fn data(&self) -> &Path {
        &self.data
    }

    /// Returns the explicit configuration override, if supplied.
    pub fn config_override(&self) -> Option<&Path> {
        self.config.as_deref()
    }
}

/// A rejected invocation. Its diagnostic never prints argument values.
#[derive(Debug)]
pub struct UsageError(&'static str);

impl fmt::Display for UsageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for UsageError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serve_flags_resolve_paths_without_touching_them() {
        let Ok(Command::Serve(options)) = Command::parse(
            ["serve", "--config", "custom.toml", "--data", "./var"].map(OsString::from),
        ) else {
            panic!("expected serve invocation");
        };
        assert_eq!(options.data(), Path::new("./var"));
        assert_eq!(options.config_override(), Some(Path::new("custom.toml")));
    }
}
