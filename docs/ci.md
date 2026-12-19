# Running CI locally

GitHub Actions checks every branch push, with no pull request required. The
workflow selects the runners and installs tools. The checks themselves live in
the `Justfile`, so the same entry points run locally.

| Command | Check |
| --- | --- |
| `just rust` | Formatting, Clippy, BRA-7 lint fixtures when present, and workspace tests. CI runs this on Linux x86-64 and arm64. |
| `just build` | Workspace build on macOS. |
| `just deny` | `cargo deny` checks, including RustSec advisories. There are no advisory exceptions. |
| `just dst` | Seed runner regression tests followed by fixed and fresh seeds. |
| `just pbt`, `just diff`, `just adv`, `just load-constrained` | Reserved checks that report their harnesses are not present yet. |
| `just web` | Frozen pnpm install, lint when defined, typecheck, unit tests, production build and Playwright. Skips before the web scaffold exists. |

Install `just`, Rust via rustup (the version is in `rust-toolchain.toml`),
`cargo-deny` and Python 3.8 or later. For web checks, use Node 24 and the pnpm
version in `web/package.json`. `just web` installs Chromium for Playwright. On
Linux with `CI=true`, it also installs Chromium's system dependencies.

`just dst` runs seeds `0`, `1` and `42`, then three fresh seeds per run. Set
`BRAID_FRESH_SEEDS` to override the fresh count. The first failure stops the run,
prints the seed and writes the replay command to the CI job summary. Run
`just replay <seed>` to use the same `dst-seed` recipe with just that seed.
`dst-seed` currently only reports the seed. When the simulator workload lands,
wire it into that recipe and read `BRAID_SEED` as an unsigned 64-bit integer.

The reserved checks do not verify the missing suites. The constrained LOAD
harness must enforce the profile in §15 when it is wired into CI.
