# Summary

Braid is one Rust binary that hosts git, code review, stacked pull requests, a native merge queue, issues, pipelines and agent sessions, and serves a Solid web app that implements every artboard on the [UI canvas](https://claude.ai/artifact/HvkvRgSkZwxdAQTs1vQgFb). This doc specifies the backend, the front end and the order to build them in. It builds on the [scar ledger](https://claude.ai/artifact/5niZqSwyrgnxn1BUX8EHjc) (118 rows, 15 invariants) and the accepted decisions in [Braid ref store and fetch serving](https://claude.ai/artifact/7q5jARu8qRbGYpCrE6HTse).

Three ideas shape everything below.

- **The forge owns the ref.** Every ref move in every repository is one entry in Braid’s own log, written by one code path, with an actor and a cause. Review rules, the queue, stacks and agent permissions are all enforced at that one point, so they are rules and not conventions.
- **The core is a set of pure state machines.** Refs, pull requests, the queue, the scheduler and sessions each take `(state, event)` and return `(state, effects)`. All time, randomness, disk and network sit behind ports. The same code runs in production and inside a deterministic simulator.
- **Agents are first-class, and they land changes by rule.** An agent is an actor with its own scoped credential. What a change needs before it lands is set by landing rules in policy: checks, an independent agent review, a person’s review, or a mix. A person is required only where a rule names one. Agent-written code still runs in the sandbox without secrets, and no agent can change the rules that judge it.

## Goals

- Deliver every screen, overlay and state on the canvas with real data, including the keyboard model and the `braid` CLI commands the screens show.
- Hold the ledger’s 15 invariants by construction, and prove each with the test type the ledger names.
- Run well on a small self-hosted machine: one binary, one data directory, no other services required.
- Treat scale as a correctness property. Every hot path has a load budget that fails CI when it regresses.
- Keep data portable. A repository exports to a plain bare git repo, and the whole instance exports to a documented archive.

## Non-goals for 1.0

Package registries, Pages hosting, federation, SAML, inbound email, wikis, pull and push mirrors, GPG verification, GitHub API or Actions compatibility, and multi-node deployment. Multi-node is designed for (the Postgres and S3 adapters) but not shipped in 1.0.

## Terms

| Term | Meaning |
| --- | --- |
| Actor | Whoever causes an event: a person, an agent session acting for a person, a pipeline job, or Braid itself (queue, restack). |
| Principal | The person an actor’s permissions derive from. A session’s principal is whoever started it. |
| Change | A pull request as the queue sees it: a head commit, a base branch and a merge method. |
| Candidate | An immutable commit the queue builds to test, stored under `refs/braid/queue/`. |
| Lane | A queue for one target branch, optionally narrowed to a set of paths. |
| Layer | One pull request in a stack. |
| Policy | The parsed `.braid/*.toml` files on a repository’s default branch. |
| Trust tier | `protected`, candidate, `member` or `untrusted`. Decides which secrets, caches and pipeline definitions a job may use. |
| Landing rule | A policy entry that says what evidence a change needs before it may enter the queue. |
| Evidence | A passing check, an agent review or a person’s review, recorded against an exact diff. |
| Review session | A read-only agent session that Braid starts to review a change for a landing rule. |
| Environment | A named set of secrets with a release rule that says when a run may receive them. |
