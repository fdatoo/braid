use super::*;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
};

#[test]
fn directory_lock_excludes_an_independent_open_and_releases_afterward() {
    let temp = tempfile::tempdir().unwrap();
    let dir = PrivateDir::open_or_create(&temp.path().join("var")).unwrap();
    let contender = openat(&dir.fd, ".", DIR_FLAGS, Mode::empty()).unwrap();
    dir.with_exclusive_lock(|| {
        assert_eq!(
            flock(&contender, FlockOperation::NonBlockingLockExclusive),
            Err(Errno::WOULDBLOCK)
        );
    })
    .unwrap();
    flock(&contender, FlockOperation::NonBlockingLockExclusive).unwrap();
}

#[test]
fn creation_is_owner_only_and_never_follows_directory_links() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("var");
    let dir = PrivateDir::open_or_create(&root).unwrap();
    dir.ensure_dir("db").unwrap();
    dir.publish("key", b"first").unwrap();
    for (path, mode) in [
        (&root, 0o700),
        (&root.join("db"), 0o700),
        (&root.join("key"), 0o600),
    ] {
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o7777,
            mode
        );
    }

    let link = temp.path().join("link");
    symlink(&root, &link).unwrap();
    assert!(PrivateDir::open_or_create(&link).is_err());
    assert!(PrivateDir::open(&link.join("")).is_err());
    symlink(&root, root.join("linked-dir")).unwrap();
    assert!(dir.ensure_dir("linked-dir").is_err());
    fs::set_permissions(root.join("db"), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(dir.ensure_dir("db").is_err());
    assert!(dir.ensure_dir("../escape").is_err());
}

#[test]
fn key_is_not_read_through_a_symlink_or_from_a_public_file() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("keys");
    let dir = PrivateDir::open_or_create(&root).unwrap();
    assert!(dir.publish("key", b"secret").unwrap());
    symlink("key", root.join("link")).unwrap();
    symlink("missing", root.join("dangling")).unwrap();
    for name in ["link", "dangling"] {
        assert!(dir.read_secret(name, &mut [0; 6]).is_err());
        assert!(!dir.publish(name, b"replace").unwrap());
        assert!(fs::symlink_metadata(root.join(name)).unwrap().is_symlink());
    }
    fs::hard_link(root.join("key"), root.join("hardlink")).unwrap();
    assert!(dir.read_secret("key", &mut [0; 6]).is_err());
    fs::remove_file(root.join("hardlink")).unwrap();
    fs::set_permissions(root.join("key"), fs::Permissions::from_mode(0o644)).unwrap();
    assert!(dir.read_secret("key", &mut [0; 6]).is_err());
    assert!(!dir.publish("key", b"replace").unwrap());
    assert_eq!(fs::read(root.join("key")).unwrap(), b"secret");

    assert!(
        std::process::Command::new("mkfifo")
            .arg(root.join("fifo"))
            .status()
            .unwrap()
            .success()
    );
    assert!(dir.read_secret("fifo", &mut [0; 6]).is_err());
}

#[cfg(target_os = "macos")]
#[test]
fn private_mode_is_not_enough_when_an_extended_acl_grants_access() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("keys");
    let dir = PrivateDir::open_or_create(&root).unwrap();
    dir.publish("key", b"secret").unwrap();
    let path = root.join("key");

    assert!(
        std::process::Command::new("chmod")
            .args(["+a", "everyone allow read"])
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o7777,
        0o600
    );
    assert_eq!(
        dir.read_secret("key", &mut [0; 6]).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
}

#[test]
fn failed_or_in_flight_write_leaves_no_partial_final_name() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("keys");
    let dir = PrivateDir::open_or_create(&root).unwrap();
    let error = dir
        .publish_with("key", |staged| {
            staged.write_all(b"par")?;
            assert!(!dir.read_secret("key", &mut [0; 6]).unwrap());
            Err(io::Error::other("injected write failure"))
        })
        .unwrap_err();
    assert_eq!(error.to_string(), "injected write failure");

    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    fs::write(
        root.join(".publish-abandoned"),
        b"partial from a killed process",
    )
    .unwrap();
    assert!(dir.publish("key", b"secret").unwrap());
    let mut key = [0; 6];
    assert!(dir.read_secret("key", &mut key).unwrap());
    assert_eq!(&key, b"secret");
}

#[test]
fn staged_writer_cannot_replace_a_concurrent_winner() {
    let temp = tempfile::tempdir().unwrap();
    let dir = PrivateDir::open_or_create(&temp.path().join("keys")).unwrap();
    let published = dir
        .publish_with("key", |file| {
            file.write_all(b"losing")?;
            assert!(dir.publish("key", b"winner")?);
            Ok(())
        })
        .unwrap();
    assert!(!published);
    let mut key = [0; 6];
    assert!(dir.read_secret("key", &mut key).unwrap());
    assert_eq!(&key, b"winner");
}
