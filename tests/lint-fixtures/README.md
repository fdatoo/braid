# Rust boundary fixtures

Run `scripts/check-lints.sh` from the workspace with the pinned Rust toolchain,
Python 3.11 or newer, and OpenSSL development headers discoverable by `pkg-config`.
This crate is a separate Cargo workspace so ordinary
workspace builds do not pull in its dependencies or compile its violations.

The gate checks two policies:

- D2: ambient I/O is restricted to the four named crate roots. The root
  `clippy.toml` names individual APIs. Rand 0.8, 0.9 and 0.10 have fixtures
  for ambient helpers and positive controls for seeded generators. A Rust
  token check reserves `OsRng` and `SysRng` outside the exempt crates because
  Clippy's type lint misses unit constructors in value expressions. This
  check ignores comments and string literals. Only `rt-tokio` may depend
  directly on Tokio, including renamed, build and test dependencies.
- AD-9: `scripts/tls-lints/clippy.toml` lists calls that disable verification
  or install a custom verifier. A second Clippy pass treats those diagnostics
  as failures in every workspace crate, regardless of ambient exemptions.
  The `ad_9_tls` fixture exercises the same pass with a source exemption.
  OpenSSL verification setters are banned regardless of argument. Use the
  verified defaults from `SslConnector` instead.

When adding a rule, add a call or type to the corresponding fixture and mark
the line Clippy should diagnose with `// methods` or `// types`. The check
requires both the expected lint at each marked line and a diagnostic for
every configured path. These are API checks, not an audit of dependencies.
When adding an I/O or TLS backend, review and cover its equivalent entry points.
