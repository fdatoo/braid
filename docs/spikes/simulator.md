# Can a seeded executor run Braid's shell?

Yes, for the three tasks in the [BRA-11 prototype](simulator/). The experiment supports D2. I found no required change to the runtime trait.

## One shell on two runtimes

The [shell](simulator/src/shell.rs) starts a request loop, a writer and a subscriber through `Runtime`. It has no conditional compilation. Both adapters use the same in-process futures channel. The writer awaits messages and sleeps before each commit. The subscriber wakes every two ticks and advances a durable cursor over committed records. The parity test compares the full records and cursor after both executors finish.

The [Tokio adapter](simulator/src/live.rs) runs local tasks with millisecond timers. The [simulator](simulator/src/sim.rs) polls one ready future at a time. Wakers insert task IDs into a sorted set. A wrapping 64-bit generator selects an index using its upper 32 bits. When the set empties, virtual time jumps to the earliest deadline and wakes everyone due before the next choice.

Keep spawning and timers under runtime control. Channel wakeups can use ordinary Rust wakers. This experiment uses local futures and an unbounded queue. It leaves multithreaded `Send` bounds and backpressure untested.

## Dependency behavior

The request loop parses two in-memory HTTP frames with `httparse`, decodes typed JSON with Serde and computes a tag with RustCrypto `argon2` using `hash_password_into`. All three ran on single-threaded WASI with [traps](simulator/replay.mjs) for clock reads, polling and random bytes. No trap fired. This covers the locked versions and those code paths only.

The fixture supplies a fixed salt and a small cost. Real salt generation belongs behind `Rng`. Hashing runs synchronously within one poll, so virtual time cannot measure its cost or expose blocking under production settings.

## Replay evidence

With Rust 1.99.0, two fresh `aarch64-apple-darwin` debug processes and a `wasm32-wasip1` release build under Node produced identical stdout for each of 0, 42, 43 and `u64::MAX`. Seed 42 produced 526 bytes with SHA-256 `aa5eaa638705abce77e21eb65b1c8d0134b0d26a4e306738de8b95460832d26d`. Seed 43 produced 487 bytes. Each poll records tick, task ID, commit count and delivery count. Each run ends with the disk contents.

On a second machine, a [GitHub-hosted Linux x86-64 runner](https://github.com/fdatoo/braid/actions/runs/50471552771) passed all three tests and reproduced the macOS digest for seed 42 with the same compiler and lockfile. Rust debug formatting of the final disk can change across toolchains.

## Crash boundary

For each seed the binary runs once uninterrupted and once with a crash after the first commit at tick 1. The second write is still pending. The harness drops the task collection, channels, ready set and timers. It checks that it owns the sole remaining disk reference. The harness retains time, generator state and trace outside the simulated process.

Fresh tasks start with no new requests. The subscriber finds the first row at tick 3 and advances the cursor once. The second write disappears. The recovery test compares the surviving record to the uninterrupted run for seeds 0 through 31. This models a process crash between atomic operations. Torn writes and external delivery acknowledgements are outside the experiment.

## Reproduce

From `docs/spikes/simulator`, with the `wasm32-wasip1` target and Node's WASI support installed:

```sh
cargo test --locked
cargo run --locked -- 42 > target/native
cargo run --locked -- 42 | cmp target/native -
cargo build --locked --release --no-default-features --target wasm32-wasip1
node replay.mjs 42 | cmp target/native -
shasum -a 256 target/native
```
