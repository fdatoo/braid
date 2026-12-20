use crate::{Config, ServeOptions};
use braid_rt::Rng;
use rt_tokio::{DirectoryLock, PrivateDir, read_regular_file};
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
const INITIALIZED: &str = ".instance-initialized";
const INITIALIZED_V1: &[u8; 2] = b"1\n";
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
/// Success commits the instance keys. A later startup must restore missing
/// keys rather than generate replacements.
pub fn bootstrap(options: &ServeOptions, rng: &dyn Rng) -> Result<Bootstrap, BootstrapError> {
    prepare(options, rng, PrivateDir::lock_exclusive, |_| Ok(())).map(|(bootstrap, _)| bootstrap)
}

pub(crate) fn prepare(
    options: &ServeOptions,
    rng: &dyn Rng,
    acquire: impl FnOnce(PrivateDir) -> io::Result<DirectoryLock>,
    validate: impl FnOnce(&Config) -> Result<(), BootstrapError>,
) -> Result<(Bootstrap, DirectoryLock), BootstrapError> {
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
    let owner = acquire(data).map_err(instance_lock_error)?;
    let data = owner.root();
    let config = match config {
        Some(config) => config,
        None => load_default_config(data)?,
    };
    validate(&config)?;
    for child in [DB, BLOBS, QUARANTINE, SNAPSHOTS, BACKUPS] {
        data.ensure_dir(child)
            .map_err(|error| BootstrapError::new(child, error))?;
    }
    let keys = FileKeyring::at_data_root(&owner).load_or_provision(rng)?;
    Ok((
        Bootstrap {
            config,
            layout: Layout {
                root: options.data().to_owned(),
            },
            keys,
        },
        owner,
    ))
}

pub(crate) fn instance_lock_error(error: io::Error) -> BootstrapError {
    let error = if error.kind() == io::ErrorKind::WouldBlock {
        io::Error::new(error.kind(), "instance is already in use")
    } else {
        error
    };
    BootstrapError::new("--data", error)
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
    /// Loads existing keys. Only a new instance can use the injected entropy
    /// to provision missing keys. Success durably commits its initialization.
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
/// `secret-encryption.key` is a separate 32-byte random key. The data root
/// holds the initialization marker so losing `keys` cannot reset identity.
pub struct FileKeyring<'a> {
    data: &'a PrivateDir,
}

impl<'a> FileKeyring<'a> {
    /// Binds the keyring to the exclusively held instance data root.
    pub fn at_data_root(owner: &'a DirectoryLock) -> Self {
        Self { data: owner.root() }
    }

    fn initialize_locked(&self, rng: &dyn Rng) -> Result<InstanceKeys, BootstrapError> {
        let marker_error = |error| BootstrapError::new(INITIALIZED, error);
        let mut version = [0; INITIALIZED_V1.len()];
        let initialized = self
            .data
            .read_secret(INITIALIZED, &mut version)
            .map_err(marker_error)?;
        if initialized && &version != INITIALIZED_V1 {
            return Err(marker_error(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported initialization marker",
            )));
        }

        // An unmarked database may predate this boundary or have been restored
        // without the marker. Even a sidecar is evidence against provisioning.
        let existing = initialized || self.database_exists()?;
        let dir = if existing {
            self.data.open_dir(KEYS).map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    missing_key()
                } else {
                    error
                }
            })
        } else {
            self.data.ensure_dir(KEYS)
        }
        .map_err(|error| BootstrapError::new(KEYS, error))?;

        let provision = (!existing).then_some(rng);
        let signing_seed = load_key(&dir, SIGNING_SEED, provision)
            .map_err(|error| BootstrapError::new(SIGNING_SEED, error))?;
        let encryption_key = load_key(&dir, ENCRYPTION_KEY, provision)
            .map_err(|error| BootstrapError::new(ENCRYPTION_KEY, error))?;

        // Both key files and their directory entries are durable. Do not
        // return a usable keyring until the root marker is durable too.
        if !initialized
            && !self
                .data
                .publish(INITIALIZED, INITIALIZED_V1)
                .map_err(marker_error)?
        {
            return Err(marker_error(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "initialization marker appeared during startup",
            )));
        }
        Ok(InstanceKeys::new(signing_seed, encryption_key))
    }

    fn database_exists(&self) -> Result<bool, BootstrapError> {
        match self.data.open_dir(DB) {
            Ok(db) => db.has_entries(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
        .map_err(|error| BootstrapError::new(DB, error))
    }
}

impl Keyring for FileKeyring<'_> {
    fn load_or_provision(&self, rng: &dyn Rng) -> Result<InstanceKeys, BootstrapError> {
        self.initialize_locked(rng)
    }
}

fn load_key(
    dir: &PrivateDir,
    name: &str,
    provision: Option<&dyn Rng>,
) -> io::Result<Zeroizing<[u8; KEY_LEN]>> {
    let mut bytes = Zeroizing::new([0; KEY_LEN]);
    if !dir.read_secret(name, &mut *bytes)? {
        let rng = provision.ok_or_else(missing_key)?;
        rng.fill_bytes(&mut *bytes)
            .map_err(|error| io::Error::new(error.kind(), "could not obtain key entropy"))?;
        dir.publish(name, &*bytes)?;
        if !dir.read_secret(name, &mut *bytes)? {
            return Err(disappeared());
        }
    }
    Ok(bytes)
}

fn missing_key() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        "key material is missing for an existing instance; restore the original key material",
    )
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
