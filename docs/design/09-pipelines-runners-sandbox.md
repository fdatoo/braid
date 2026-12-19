# Pipelines, runners and the sandbox

Runners execute three kinds of work in the same sandbox: pipeline jobs, queue runs and hosted agent sessions. The scheduler hands out work as leases, the runner builds the sandbox from an allowlist, and nothing outlives its lease.

## Pipeline definition

`.braid/pipeline.toml` is Braid’s own format. It is not compatible with GitHub Actions (D16).

```toml
[pipeline]
cancel_superseded = true

[[job]]
name = "unit"
image = "ghcr.io/acme/go@sha256:..."   # by digest only
needs = ["build"]
on = ["push", "pull_request", "queue"]
run = ["go test ./... -count=1"]
timeout = "10m"
cache = [{ key = "go-mod", paths = ["/root/go/pkg/mod"] }]
artifacts = ["coverage.out"]
secrets = []
network = "off"
```

- **Triggers:** `push`, `pull_request`, `queue`, `session`, `tag`, `manual`. The pipelines screen’s filters (main, merge queue, pull requests, sessions) are these triggers.
- **Jobs** form a DAG through `needs`. A job is a list of shell commands run in one image. Images are referenced by digest. A tag reference is resolved to a digest when the policy is saved and stored that way (CI-14).
- **Checks** are job names. A check’s state for a commit is the latest job of that name for that commit and trigger. An external status API (`checks:write` scope) lets other CI systems report a named check for a commit (D31).
- **Superseded runs** on the same branch are cancelled when policy says so.

## Trust tiers

Every run has a trust tier computed by one function from the commits being built, never from the person or branch (CI-8).

| Tier | When | Pipeline definition from | Secrets | Cache access |
| --- | --- | --- | --- | --- |
| `protected` | Commits on protected branches | The target branch | Those of the job’s environment, once its release rule is met | Reads and writes `protected` |
| candidate | Queue candidates | The target branch | None by default. Policy may name test secrets for the queue. | Reads protected, writes a per-batch namespace promoted on merge |
| `member` | Branches where every commit not already on a protected branch was pushed by a human member | The commit itself | None by default. Policy may allow named secrets. | Reads `protected`, reads and writes `member` |
| `untrusted` | Any commit authored or pushed by an agent session or from a fork that is not yet on a protected branch. A maintainer may approve an exact head SHA to run it as member. | The target branch | None | Reads `protected`, reads and writes its own per-branch namespace |

Mixed branches take the least trusted tier. The tier limits what a run may touch and has no say in whether a change may land, which landing rules decide. A maintainer’s run approval is a row keyed on the head SHA, and a job runs only that SHA after checking it belongs to the pull request (CI-7). A less trusted run can never write anything a more trusted run reads (CI-4). The secret set and token permissions for every `(tier, trigger, definition source)` come from one reference table that the property tests assert (CI-6).

## Environments and secrets

Landing and secrets are decided separately (D40). Landing rules decide what may reach a protected branch. Environments decide what may run with secrets once it is there (D44).

A secret belongs to an environment, for example `production`, and a job names at most one environment. Each environment has a release rule in `pipeline.toml`:

- `auto` releases its secrets to any run on the protected branch.
- `read` releases them only when every commit since the environment’s last successful run has human evidence or has been marked read.
- `approve` asks a maintainer for each run.

New environments start as `read`. Code that no person has read can therefore land and be tested, and it reaches deploy credentials only under a rule the owner chose. Jobs with no environment get no secrets on any tier except the test secrets policy names.

## Scheduler and leases

`braid-sched` is a core like the others. Runners long-poll for work, and the server answers with a lease: job, snapshot manifest, sandbox spec, a job token and a deadline. The runner must acknowledge within seconds and renew periodically. An unacknowledged or expired lease returns the job to the queue and revokes its token (CI-16). Every job ends in exactly one of: succeeded, failed, cancelled, timed out, or lost with a reason.

Slots are shared in priority order: queue runs, pipelines on protected branches, interactive sessions, then pull request pipelines (D34). Sessions also have their own concurrency cap from `agents.toml`, which is what “2 of 3 runner slots in use” and “starts in about 9 minutes” report.

## Runner protocol

All traffic is HTTPS from runner to server: a long-poll to acquire a lease, POSTs to renew, upload log chunks and artifacts and report step results, and a server-sent event stream for commands that must reach a running job at once (cancel, and for sessions, prompts and interrupts). There are no inbound ports on a runner and no WebSockets (D17).

## Sandbox

The runner builds a `SandboxSpec` struct with a fixed set of fields: root filesystem (the image, read-only), the tree snapshot (read-only lower layer), a writable upper layer with a size cap, CPU and memory limits, a process limit, a wall-clock limit, declared cache mounts, declared secrets as environment variables for the steps that declare them, and a network mode. There is no field for extra capabilities, devices, host mounts or namespaces, so a job cannot ask for them (CI-1).

- **Engine.** gVisor (`runsc`) by default. A Firecracker microVM driver is the second engine behind the same `Sandbox` trait. Plain containers are never used (CI-17). Hosted work needs Linux. On macOS, `braid serve` runs but offers attached agents only (D8).
- **Network.** `off` by default: no interface but loopback. `allowlist` routes through an egress proxy on the runner that permits named hosts from policy and always blocks private, link-local and the server’s own addresses. Image pulls happen outside the sandbox, by the runner, through the same address policy.
- **Git access.** The workspace arrives as a snapshot, so most jobs need no credential. When a job or session uses git against Braid, a credential helper inside the sandbox talks to the runner over a socket, and the runner attaches the lease’s token to the request. The token is never written to the workspace or the environment (CI-13).
- **Teardown.** When the lease ends, the sandbox is destroyed with its upper layer and processes, the token is revoked, and only then are artifacts published. Artifacts are scanned for every token minted for the job before publishing (CI-3, CI-5, CI-13).
- **Engine tracking.** The engine version is pinned and checked against its security releases in CI, and the escape canaries (mount a device, reach the host, read host files, list host processes) run on every engine upgrade (CI-2).

## Logs, artifacts and caches

Logs stream from the runner in chunks with offsets. The server stores chunks in the blob store, indexes them in `stream.db` and forwards them to subscribed browsers as events. A runner that reconnects resumes from the last acknowledged offset. Secrets are masked in logs as a courtesy, and masking is not treated as a security boundary.

Artifacts and caches are blobs with owner rows. Cache keys are computed by the server from the job’s declared key, the trust tier and the branch namespace, and a restore writes only the declared paths, rejecting archive entries that escape them (CI-5). Artifacts, logs and raw repository files are served from the content origin with a forced inert content type (CI-15).

## What the pipeline screens need

The run page reads jobs, their `needs` graph, step results, log chunks (searchable, with timestamps), artifacts and the source line in `pipeline.toml` that defined the job. “Re-run failed” creates new jobs for the same commit. “Fix with agent” and the one-paragraph failure explanation under the log are an ask run and a session start with the failing job attached, described in the next section.
