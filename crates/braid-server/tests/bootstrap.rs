//! Exercises the startup shell with controlled entropy and real files.

#![cfg(any(target_os = "linux", target_os = "macos"))]

use braid_rt::Rng;
use braid_server::{Config, ServeOptions, bootstrap};
use rt_tokio::PrivateDir;
use std::{
    io,
    path::Path,
    process::Command,
    sync::{
        Barrier,
        atomic::{AtomicU8, Ordering},
    },
    thread,
};

struct Entropy(AtomicU8);

struct NoEntropy;

impl Rng for NoEntropy {
    fn fill_bytes(&self, _: &mut [u8]) -> io::Result<()> {
        panic!("startup must not try to provision a replacement key");
    }
}

impl Entropy {
    fn new(next: u8) -> Self {
        Self(AtomicU8::new(next))
    }
}

impl Rng for Entropy {
    fn fill_bytes(&self, dst: &mut [u8]) -> io::Result<()> {
        let next = self.0.fetch_add(1, Ordering::Relaxed);
        if next == 0 {
            return Err(io::Error::other("sensitive entropy diagnostic"));
        }
        dst.fill(next);
        Ok(())
    }
}

#[test]
fn first_boot_builds_layout_and_restart_uses_the_same_independent_keys() {
    let temp = tempfile::tempdir().unwrap();
    let options = ServeOptions::new(temp.path().join("var"));
    let first = bootstrap(&options, &Entropy::new(1)).unwrap();
    assert_eq!(first.config, Config::default());
    assert!(!first.config.signup_open);
    assert!(!first.config.anonymous_access);
    assert!(!first.config.trust_proxy_headers);
    assert_eq!(
        (first.config.http_port, first.config.ssh_port),
        (7420, 2222)
    );
    for dir in ["keys", "db", "blobs", "quarantine", "snapshots", "backups"] {
        PrivateDir::open(&options.data().join(dir)).unwrap();
    }
    let config = rt_tokio::read_regular_file(&options.data().join("braid.toml"), 8192).unwrap();
    assert!(!config.is_empty());
    assert_eq!(first.keys.expose_signing_seed(), &[1; 32]);
    assert_eq!(first.keys.expose_encryption_key(), &[2; 32]);

    let restart = bootstrap(&options, &Entropy::new(0)).unwrap();
    assert_eq!(
        restart.keys.expose_signing_seed(),
        first.keys.expose_signing_seed()
    );
    assert_eq!(
        restart.keys.expose_encryption_key(),
        first.keys.expose_encryption_key()
    );
}

#[test]
fn concurrent_bootstraps_converge_on_one_keypair() {
    let temp = tempfile::tempdir().unwrap();
    let options = ServeOptions::new(temp.path().join("var"));
    let barrier = Barrier::new(8);
    let entropy = Entropy::new(1);
    let results = thread::scope(|scope| {
        let threads: Vec<_> = (1..=8)
            .map(|_| {
                let (options, barrier, entropy) = (&options, &barrier, &entropy);
                scope.spawn(move || {
                    barrier.wait();
                    bootstrap(options, entropy).unwrap().keys
                })
            })
            .collect();
        threads
            .into_iter()
            .map(|task| task.join().unwrap())
            .collect::<Vec<_>>()
    });
    for keys in &results {
        assert_eq!(keys.expose_signing_seed(), results[0].expose_signing_seed());
        assert_eq!(
            keys.expose_encryption_key(),
            results[0].expose_encryption_key()
        );
        assert_ne!(keys.expose_signing_seed(), keys.expose_encryption_key());
    }
    assert_eq!(
        entropy.0.load(Ordering::Relaxed),
        3,
        "only one boot drew entropy"
    );
    remove_fixture(&options.data().join("keys"));
    assert_missing_key(&options, "keys");
}

#[test]
fn initialized_instance_refuses_to_replace_either_missing_key() {
    for (missing, remaining, expected) in [
        ("instance-signing.key", "secret-encryption.key", [2; 32]),
        ("secret-encryption.key", "instance-signing.key", [1; 32]),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let options = ServeOptions::new(temp.path().join("var"));
        bootstrap(&options, &Entropy::new(1)).unwrap();
        let keys_path = options.data().join("keys");
        remove_fixture(&keys_path.join(missing));

        assert_missing_key(&options, missing);
        let keys = PrivateDir::open(&keys_path).unwrap();
        assert!(!keys.read_secret(missing, &mut [0; 32]).unwrap());
        let mut original = [0; 32];
        assert!(keys.read_secret(remaining, &mut original).unwrap());
        assert_eq!(original, expected);
    }
}

#[test]
fn initialized_instance_refuses_to_recreate_the_keys_directory() {
    let temp = tempfile::tempdir().unwrap();
    let options = ServeOptions::new(temp.path().join("var"));
    bootstrap(&options, &Entropy::new(1)).unwrap();
    let keys_path = options.data().join("keys");
    remove_fixture(&keys_path);

    assert_missing_key(&options, "keys");
    assert_eq!(
        PrivateDir::open(&keys_path).err().unwrap().kind(),
        io::ErrorKind::NotFound
    );
}

#[test]
fn unmarked_database_with_no_keys_fails_closed() {
    let temp = tempfile::tempdir().unwrap();
    let options = ServeOptions::new(temp.path().join("var"));
    let root = PrivateDir::open_or_create(options.data()).unwrap();
    let db = root.ensure_dir("db").unwrap();
    db.publish("meta.db", b"sensitive database fixture")
        .unwrap();

    assert_missing_key(&options, "keys");
    assert_eq!(
        PrivateDir::open(&options.data().join("keys"))
            .err()
            .unwrap()
            .kind(),
        io::ErrorKind::NotFound
    );
}

#[test]
fn unmarked_database_with_only_one_key_fails_closed() {
    let temp = tempfile::tempdir().unwrap();
    let options = ServeOptions::new(temp.path().join("var"));
    let root = PrivateDir::open_or_create(options.data()).unwrap();
    root.ensure_dir("db")
        .unwrap()
        .publish("meta.db-wal", b"existing database")
        .unwrap();
    let keys = root.ensure_dir("keys").unwrap();
    keys.publish("instance-signing.key", &[4; 32]).unwrap();

    assert_missing_key(&options, "secret-encryption.key");
    assert!(
        !keys
            .read_secret("secret-encryption.key", &mut [0; 32])
            .unwrap()
    );
}

#[test]
fn unmarked_database_with_valid_keys_can_be_adopted() {
    let temp = tempfile::tempdir().unwrap();
    let options = ServeOptions::new(temp.path().join("var"));
    let root = PrivateDir::open_or_create(options.data()).unwrap();
    root.ensure_dir("db")
        .unwrap()
        .publish("meta.db", b"existing database")
        .unwrap();
    let keys = root.ensure_dir("keys").unwrap();
    keys.publish("instance-signing.key", &[4; 32]).unwrap();
    keys.publish("secret-encryption.key", &[5; 32]).unwrap();

    let adopted = bootstrap(&options, &NoEntropy).unwrap().keys;
    assert_eq!(adopted.expose_signing_seed(), &[4; 32]);
    assert_eq!(adopted.expose_encryption_key(), &[5; 32]);
    remove_fixture(&options.data().join("db/meta.db"));
    remove_fixture(&options.data().join("keys"));
    assert_missing_key(&options, "keys");
}

#[test]
fn unknown_initialization_marker_never_authorizes_provisioning() {
    let temp = tempfile::tempdir().unwrap();
    let options = ServeOptions::new(temp.path().join("var"));
    let root = PrivateDir::open_or_create(options.data()).unwrap();
    root.publish(".instance-initialized", b"x!").unwrap();

    let error = bootstrap(&options, &NoEntropy).err().unwrap().to_string();
    assert_eq!(
        error,
        ".instance-initialized: unsupported initialization marker"
    );
    assert_eq!(
        PrivateDir::open(&options.data().join("keys"))
            .err()
            .unwrap()
            .kind(),
        io::ErrorKind::NotFound
    );
}

#[test]
fn retry_after_partial_provisioning_keeps_the_published_key() {
    let temp = tempfile::tempdir().unwrap();
    let options = ServeOptions::new(temp.path().join("var"));
    let error = bootstrap(&options, &Entropy::new(u8::MAX))
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("secret-encryption.key"), "{error}");
    assert!(!error.contains("sensitive entropy diagnostic"), "{error}");

    let keys = bootstrap(&options, &Entropy::new(8)).unwrap().keys;
    assert_eq!(keys.expose_signing_seed(), &[u8::MAX; 32]);
    assert_eq!(keys.expose_encryption_key(), &[8; 32]);
    remove_fixture(&options.data().join("keys/instance-signing.key"));
    assert_missing_key(&options, "instance-signing.key");
}

fn assert_missing_key(options: &ServeOptions, name: &str) {
    let error = bootstrap(options, &NoEntropy).err().unwrap().to_string();
    assert!(error.starts_with(&format!("{name}:")), "{error}");
    assert!(error.contains("restore"), "{error}");
    assert!(!error.contains("sensitive database fixture"), "{error}");
    assert!(
        !error.contains(&options.data().display().to_string()),
        "{error}"
    );
}

fn remove_fixture(path: &Path) {
    assert!(
        Command::new("rm")
            .arg("-r")
            .arg(path)
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn malformed_key_is_not_replaced() {
    let temp = tempfile::tempdir().unwrap();
    let options = ServeOptions::new(temp.path().join("var"));
    let root = PrivateDir::open_or_create(options.data()).unwrap();
    let keys = root.ensure_dir("keys").unwrap();
    keys.publish("instance-signing.key", b"not a seed").unwrap();

    let error = bootstrap(&options, &Entropy::new(3))
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("instance-signing.key"), "{error}");
    assert!(!error.contains("not a seed"), "{error}");
    let mut original = [0; 10];
    assert!(
        keys.read_secret("instance-signing.key", &mut original)
            .unwrap()
    );
    assert_eq!(&original, b"not a seed");
}

#[test]
fn config_override_is_used_without_writing_default_config() {
    let temp = tempfile::Builder::new()
        .permissions(private_mode())
        .tempdir()
        .unwrap();
    let fixtures = PrivateDir::open(temp.path()).unwrap();
    fixtures
        .publish("override.toml", b"http_port = 9040\n")
        .unwrap();
    let options =
        ServeOptions::new(temp.path().join("var")).with_config(temp.path().join("override.toml"));

    assert_eq!(
        bootstrap(&options, &Entropy::new(2))
            .unwrap()
            .config
            .http_port,
        9040
    );
    let error = rt_tokio::read_regular_file(&options.data().join("braid.toml"), 8192).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
}

#[test]
fn bad_explicit_config_reports_the_key_before_creating_anything() {
    let temp = tempfile::Builder::new()
        .permissions(private_mode())
        .tempdir()
        .unwrap();
    let fixtures = PrivateDir::open(temp.path()).unwrap();
    let options =
        ServeOptions::new(temp.path().join("var")).with_config(temp.path().join("override.toml"));

    let missing = bootstrap(&options, &Entropy::new(2))
        .err()
        .unwrap()
        .to_string();
    assert!(missing.contains("--config"), "{missing}");
    fixtures
        .publish("override.toml", b"ssh_port = 'sensitive value'\n")
        .unwrap();

    let invalid = bootstrap(&options, &Entropy::new(2))
        .err()
        .unwrap()
        .to_string();
    assert!(invalid.contains("ssh_port"), "{invalid}");
    assert!(!invalid.contains("sensitive value"), "{invalid}");
    assert_eq!(
        PrivateDir::open(options.data()).err().unwrap().kind(),
        io::ErrorKind::NotFound
    );
}

#[test]
fn invalid_default_config_is_not_replaced_and_no_keys_are_provisioned() {
    let temp = tempfile::tempdir().unwrap();
    let options = ServeOptions::new(temp.path().join("var"));
    let root = PrivateDir::open_or_create(options.data()).unwrap();
    let malformed = b"signup_open = 'sensitive value'\n";
    root.publish("braid.toml", malformed).unwrap();

    let error = bootstrap(&options, &Entropy::new(1))
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.contains("braid.toml") && error.contains("signup_open"),
        "{error}"
    );
    assert!(!error.contains("sensitive value"), "{error}");
    assert_eq!(
        root.read_file("braid.toml", 8192).unwrap().as_deref(),
        Some(&malformed[..])
    );
    assert_eq!(
        PrivateDir::open(&options.data().join("keys"))
            .err()
            .unwrap()
            .kind(),
        io::ErrorKind::NotFound
    );
}

fn private_mode() -> std::fs::Permissions {
    use std::os::unix::fs::PermissionsExt;
    std::fs::Permissions::from_mode(0o700)
}
