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
}

impl Command {
    /// Parses arguments after the executable name, without filesystem access.
    pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Self, UsageError> {
        let mut args = args.into_iter();
        match args.next().as_deref().and_then(|arg| arg.to_str()) {
            Some("--version") if args.next().is_none() => return Ok(Self::Version),
            Some("serve") => {}
            _ => return Err(UsageError("expected --version or serve")),
        }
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
            let value = args
                .next()
                .filter(|v| !v.is_empty() && !v.as_encoded_bytes().starts_with(b"-"))
                .ok_or(UsageError(missing))?;
            *slot = Some(PathBuf::from(value));
        }
        let data = data.ok_or(UsageError("serve requires --data"))?;
        Ok(Self::Serve(ServeOptions { data, config }))
    }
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
