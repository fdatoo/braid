//! Checks the version advertised by the installed command.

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
