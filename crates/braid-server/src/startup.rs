use crate::{Config, ServeOptions};
use braid_rt::Rng;
use rt_tokio::{PrivateDir, read_regular_file};
use std::{error::Error, fmt, io, path::PathBuf};
use zeroize::Zeroizing;

const CONFIG_NAME: &str = "braid.toml";
const CONFIG_LIMIT: usize = 64 * 1024;
const DEFAULT_CONFIG: &[u8] = b"\
http_port = 7420\n\
ssh_port = 2222\n\
signup_open = false\n\
anonymous_access = false\n\
trust_proxy_headers = false\n";
const KEYS: &str = "keys";
const DB: &str = "db";
const BLOBS: &str = "blobs";
const QUARANTINE: &str = "quarantine";
const SNAPSHOTS: &str = "snapshots";
const BACKUPS: &str = "backups";
const SIGNING_SEED: &str = "instance-signing.key";
const ENCRYPTION_KEY: &str = "secret-encryption.key";
const KEY_LEN: usize = 32;

/// The paths and validated inputs needed before opening storage or listeners.
pub struct Bootstrap {
    /// Validated configuration.
    pub config: Config,
    /// Prepared data directories.
    pub layout: Layout,
    /// Persisted instance secrets.
    pub keys: InstanceKeys,
}

/// Prepares startup inputs synchronously, before starting server tasks.
/// This does not open databases, bind listeners or emit logs.
///
/// The data root must have an existing, operator-trusted parent. An explicit
/// config override must exist and is validated before any data is created.
pub fn bootstrap(options: &ServeOptions, rng: &dyn Rng) -> Result<Bootstrap, BootstrapError> {
    let config = options
        .config_override()
        .map(|path| {
            let bytes = read_regular_file(path, CONFIG_LIMIT)
                .map_err(|error| BootstrapError::new("--config", error))?;
            parse_config("--config", &bytes)
        })
        .transpose()?;

    let data = PrivateDir::open_or_create(options.data())
        .map_err(|error| BootstrapError::new("--data", error))?;
    let config = match config {
        Some(config) => config,
        None => load_default_config(&data)?,
    };
    for child in [DB, BLOBS, QUARANTINE, SNAPSHOTS, BACKUPS] {
        data.ensure_dir(child)
            .map_err(|error| BootstrapError::new(child, error))?;
    }
    let keys = data
        .ensure_dir(KEYS)
        .map_err(|error| BootstrapError::new(KEYS, error))?;
    let keys = FileKeyring::new(keys).load_or_provision(rng)?;
    Ok(Bootstrap {
        config,
        layout: Layout {
            root: options.data().to_owned(),
        },
        keys,
    })
}

fn load_default_config(data: &PrivateDir) -> Result<Config, BootstrapError> {
    let context = |error| BootstrapError::new(CONFIG_NAME, error);
    let bytes = match data.read_file(CONFIG_NAME, CONFIG_LIMIT).map_err(context)? {
        Some(bytes) => bytes,
        None => {
            data.publish(CONFIG_NAME, DEFAULT_CONFIG).map_err(context)?;
            // Another startup or the operator may have supplied the file.
            data.read_file(CONFIG_NAME, CONFIG_LIMIT)
                .map_err(context)?
                .ok_or_else(|| context(disappeared()))?
        }
    };
    parse_config(CONFIG_NAME, &bytes)
}

fn parse_config(item: &'static str, bytes: &[u8]) -> Result<Config, BootstrapError> {
    Config::parse(bytes).map_err(|error| BootstrapError::new(item, error))
}

/// Prepared on-disk directory layout.
pub struct Layout {
    root: PathBuf,
}

impl Layout {
    /// Directory for the database files.
    pub fn db(&self) -> PathBuf {
        self.root.join(DB)
    }

    /// Directory for immutable blob data.
    pub fn blobs(&self) -> PathBuf {
        self.root.join(BLOBS)
    }

    /// Directory for incoming objects and uploads.
    pub fn quarantine(&self) -> PathBuf {
        self.root.join(QUARANTINE)
    }

    /// Directory for the local runner cache.
    pub fn snapshots(&self) -> PathBuf {
        self.root.join(SNAPSHOTS)
    }

    /// Default directory for backups.
    pub fn backups(&self) -> PathBuf {
        self.root.join(BACKUPS)
    }
}

/// The port for loading or provisioning the server's instance secrets.
pub trait Keyring {
    /// Loads existing keys and provisions only missing keys, using injected
    /// entropy. Returns no keys unless both keys are available.
    fn load_or_provision(&self, rng: &dyn Rng) -> Result<InstanceKeys, BootstrapError>;
}

/// Instance keys with no logging or serialization traits.
///
/// ```compile_fail,E0277
/// use braid_server::InstanceKeys;
/// fn log(keys: &InstanceKeys) {
///     eprintln!("{keys:?}");
/// }
/// ```
pub struct InstanceKeys {
    signing_seed: Zeroizing<[u8; KEY_LEN]>,
    encryption_key: Zeroizing<[u8; KEY_LEN]>,
}

impl InstanceKeys {
    /// Constructs the key values returned by a keyring implementation.
    pub fn new(
        signing_seed: Zeroizing<[u8; KEY_LEN]>,
        encryption_key: Zeroizing<[u8; KEY_LEN]>,
    ) -> Self {
        Self {
            signing_seed,
            encryption_key,
        }
    }

    /// Borrows the raw Ed25519 seed for use with an SSH signing library.
    pub fn expose_signing_seed(&self) -> &[u8; KEY_LEN] {
        &self.signing_seed
    }

    /// Borrows the independent raw key for the secret-encryption adapter.
    pub fn expose_encryption_key(&self) -> &[u8; KEY_LEN] {
        &self.encryption_key
    }
}

/// A keyring backed by owner-only files in the data layout's `keys` directory.
/// `instance-signing.key` is the raw 32-byte Ed25519 seed;
/// `secret-encryption.key` is a separate 32-byte random key. Missing files
/// are provisioned independently so a failed first boot can be retried.
pub struct FileKeyring {
    dir: PrivateDir,
}

impl FileKeyring {
    /// Binds the keyring to an already checked private directory.
    pub fn new(dir: PrivateDir) -> Self {
        Self { dir }
    }

    fn load_key(&self, name: &'static str, rng: &dyn Rng) -> io::Result<Zeroizing<[u8; KEY_LEN]>> {
        let mut bytes = Zeroizing::new([0; KEY_LEN]);
        if !self.dir.read_secret(name, &mut *bytes)? {
            rng.fill_bytes(&mut *bytes)
                .map_err(|error| io::Error::new(error.kind(), "could not obtain key entropy"))?;
            self.dir.publish(name, &*bytes)?;
            if !self.dir.read_secret(name, &mut *bytes)? {
                return Err(disappeared());
            }
        }
        Ok(bytes)
    }
}

impl Keyring for FileKeyring {
    fn load_or_provision(&self, rng: &dyn Rng) -> Result<InstanceKeys, BootstrapError> {
        let signing_seed = self
            .load_key(SIGNING_SEED, rng)
            .map_err(|error| BootstrapError::new(SIGNING_SEED, error))?;
        let encryption_key = self
            .load_key(ENCRYPTION_KEY, rng)
            .map_err(|error| BootstrapError::new(ENCRYPTION_KEY, error))?;
        Ok(InstanceKeys::new(signing_seed, encryption_key))
    }
}

fn disappeared() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "file disappeared during startup")
}

/// Startup failed at the named input, layout entry or key.
#[derive(Debug)]
pub struct BootstrapError {
    item: &'static str,
    source: Box<dyn Error + Send + Sync>,
}

impl BootstrapError {
    /// Wraps a startup error with a static name such as a key or file name.
    /// The source must not contain config values or secret material.
    pub fn new(item: &'static str, source: impl Error + Send + Sync + 'static) -> Self {
        Self {
            item,
            source: Box::new(source),
        }
    }
}

impl fmt::Display for BootstrapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.item, self.source)
    }
}

impl Error for BootstrapError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.source.as_ref())
    }
}
