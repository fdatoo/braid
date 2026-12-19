# Running CI locally

GitHub Actions checks every branch push, with no pull request required. The
workflow selects the runners and installs tools. The checks themselves live in
the `Justfile`, so the same entry points run locally.

| Command | Check |
| --- | --- |
| `just rust` | Formatting, Clippy, runtime and TLS fixtures, and workspace tests. CI runs this on Linux x86-64 and arm64. |
| `just macos` | Workspace build followed by the same Rust checks on macOS, including platform-specific code. |
| `just deny` | `cargo deny` checks, including RustSec advisories. There are no advisory exceptions. |
| `just dst` | Seed runner tests, runtime replay and the simulator harness with fixed and fresh seeds. |
| `just pbt` | Check authorization and credential properties and run conformance on the memory and SQLite adapters. |
| `just diff` | Compare SQLite operation results and committed logs against the memory reference. |
| `just adv` | Check exact form types, parser budgets, body caps and deadlines over live and simulated HTTP. |
| `just load-constrained` | Bootstrap slot for constrained load testing. |
| `just ledger-report` | Test the ledger checker and report missing rows. CI uses this during M0 development. |
| `just ledger` | Fail on missing coverage through the current milestone. Required at M0 exit. |
| `just web` | Frozen pnpm install, lint, typecheck, unit tests, production build and Playwright. |

Install `just`, Rust via rustup (the version is in `rust-toolchain.toml`),
`cargo-deny` and Python 3.11 or later. For web checks, use Node 24 and the pnpm
version in `web/package.json`. `just web` installs Chromium for Playwright. On
Linux with `CI=true`, it also installs Chromium's system dependencies.

`just dst` runs seeds `0`, `1` and `42`, then three fresh seeds per run. Set
`BRAID_FRESH_SEEDS` to override the fresh count. The first failure stops the run,
prints the seed and writes the replay command to the CI job summary. Run
`just replay <seed>` to use the same `dst-seed` recipe with just that seed.
`dst-seed` compares scheduler traces and channel output for repeated runs
with the same `BRAID_SEED`, including a run with extra entropy draws.
For each seed it also checks live credential revocation (WA-5) and concurrent
in-memory database operations on the seeded scheduler, including races to
redeem TOTP steps, recovery codes, invites and passkey challenges (AD-5).
The passkey workload signs deterministic WebAuthn assertions and verifies
passwordless grants, browser binding and counter denial. The outbox subscriber
test restarts after commit and again after sending an effect without a
checkpoint. The HTTP workload checks request caps and deadlines, rate-limit
refill and admission before resource or password work (AD-4, OP-1). These
checks do not exercise the full sign-in flow. To replay only the simulator workload,
run `cargo xtask sim --seed <seed>`.

Each seed also runs SQLite conformance through the fault-injecting VFS.
Isolated children cut sequential, concurrent and credential lifecycle
writes. The parent reopens each image and checks the committed prefix.
These tests exercise the real SQLite writer outside the simulator. The DST
job has a 20-minute limit including compilation and all six seed runs.

`just pbt` also tests every ordered pair of credential purposes (WA-6).
Only a bearer minted for the receiving operation's purpose can verify. The
passkey property checks that a disabled account cannot get a session, even
with a valid signature and current credential versions (AD-6).

## Generated API files

Run `cargo xtask openapi` after changing a route or a wire type. Review
and commit the document and client under `web/src/api/` together. The Web
job regenerates them in a clean checkout before running `just web` and
rejects both changed and untracked output.

## Pending correctness suites

Each pending suite prints a notice locally. In GitHub Actions it emits a
warning and writes the same notice to its job summary. A passing bootstrap
slot never counts as suite evidence. In particular, the DST seed runner tests
check seed selection, dispatch and replay reporting, not simulator behavior.

| Slot | Work that wires in the suite |
| --- | --- |
| DST | The harness runs now. Sign-in with crashes joins in BRA-58. |
| DIFF | Database comparisons run now. Stock Git comparisons begin in M1. |
| LOAD-constrained | BRA-52, BRA-59 |

Wire real workloads into the corresponding `just` recipe as they are
introduced, with failures still failing the job. Replace the pending notice
when the suite is wired. The constrained LOAD workload must enforce the
profile in §15.
