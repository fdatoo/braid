//! Checks argument handling of the installed command.

use std::process::Command;

#[test]
fn version_matches_package() {
    let output = Command::new(env!("CARGO_BIN_EXE_braid"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(output.status.success());
    let expected = concat!("braid ", env!("CARGO_PKG_VERSION"), "\n");
    assert_eq!(output.stdout, expected.as_bytes());
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn serve_without_the_runtime_wiring_does_not_create_data_or_claim_to_listen() {
    let workdir = tempfile::tempdir().unwrap();
    for args in [
        &["serve"][..],
        &["serve", "--data"][..],
        &["serve", "--data", "var", "--config"][..],
        &["serve", "--data", "var", "--unknown"][..],
        &["serve", "--data", "var"][..],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_braid"))
            .args(args)
            .current_dir(workdir.path())
            .output()
            .unwrap();
        assert!(!output.status.success(), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
        assert_eq!(
            rt_tokio::PrivateDir::open(&workdir.path().join("var"))
                .err()
                .unwrap()
                .kind(),
            std::io::ErrorKind::NotFound,
            "{args:?}"
        );
    }
}
