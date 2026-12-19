# Rust boundary fixtures

Run `scripts/check-lints.sh` from the workspace with the pinned Rust toolchain
and Python 3.11 or newer. The `native-tls` fixture needs OpenSSL development
headers on Linux. This crate is a separate Cargo workspace so ordinary
workspace builds do not pull in its dependencies or compile its violations.

The gate checks two policies:

- D2: ambient I/O is restricted to the four named crate roots. The root
  `clippy.toml` names individual APIs. The gate also rejects direct Tokio
  dependencies, including renamed and dev dependencies, outside those crates.
  Plain values such as durations and IP addresses are not ambient I/O.
- AD-9: `scripts/tls-lints/clippy.toml` lists calls that disable verification
  or install a custom verifier. A second Clippy pass treats those diagnostics
  as failures in every workspace crate, regardless of ambient exemptions.
  The `ad_9_tls` fixture exercises the same pass with a source exemption.

When adding a rule, add a call or type to the corresponding fixture and mark
the line Clippy should diagnose with `// methods` or `// types`. The check
requires both the expected lint at each marked line and a diagnostic for
every configured path. These are API checks, not an audit of dependencies.
When adding an I/O or TLS backend, review and cover its equivalent entry points.
