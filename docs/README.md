# Braid docs

The design doc lives here as one file per section, in `design/`. These files are the canonical design: change them in the same commit as any code that departs from them. The diagrams referenced by `*Diagram: ...*` lines were not carried over from the original doc.

| Question | File |
| --- | --- |
| What is Braid, its goals, non-goals and terms | `design/01-summary.md` |
| Constraints decided before the design, and how the 15 invariants are held | `design/02-fixed-decisions-and-invariants.md` |
| Processes, layers (cores, ports, shell, edges), crate layout, request flow | `design/03-system-architecture.md` |
| Ref log, object storage, push, fetch, diff and merge, LFS, GC, export | `design/04-git-layer.md` |
| `Db` trait contract, SQLite files and group commit, tables, blob store | `design/05-database.md` |
| Roles, actors, the authz decision table, sign-in, credentials, signing | `design/06-identity-permissions-tokens.md` |
| `.braid/` policy, branch rules, pull requests, review, landing rules and evidence, merge box, stacks | `design/07-policy-pulls-review-stacks.md` |
| Merge queue: lanes, batches, candidates, checks, merge step, controls | `design/08-merge-queue.md` |
| `pipeline.toml`, trust tiers, environments, scheduler, runner protocol, sandbox | `design/09-pipelines-runners-sandbox.md` |
| Agent sessions, ACP, push approval, lifecycle | `design/10-agent-sessions.md` |
| Issues and planning | `design/11-issues-and-planning.md` |
| Public API shape, rendered content, content origin, event stream, notifications, webhooks, search, audit | `design/12-api-events-search-integrations.md` |
| Front-end stack, data layer, merge box, keyboard model, settings screens | `design/13-front-end.md` |
| Test kinds (DST, PBT, TLA+, DIFF, ADV, LOAD), simulator, conformance suite | `design/14-correctness-program.md` |
| Workload model, hardware profiles, load budgets | `design/15-scalability.md` |
| Data directory, first-run setup, upgrades, backup, observability | `design/16-self-hosting-and-operations.md` |
| Which artboard maps to which route, backend and milestone | `design/17-screen-coverage.md` |
| Milestones M0 to M9, rules every milestone follows, risks | `design/18-sequencing.md` |
| Decisions D1 to D45 with reasons, and canvas changes they imply | `design/19-decisions.md` |

Two companion documents the design builds on:

| File | What it is |
| --- | --- |
| `ledger.md` | The scar ledger: 118 failures from other forges, each with the invariant Braid holds and the test that catches it. Row IDs such as WA-5 or MQ-1 are referenced everywhere. |
| `ref-store.md` | The ref store and fetch serving design, with the decisions the git layer rests on. |

The ledger and ref store were converted from Claude Docs ([scar ledger](https://claude.ai/artifact/5niZqSwyrgnxn1BUX8EHjc), [ref store](https://claude.ai/artifact/7q5jARu8qRbGYpCrE6HTse)), and `../design/canvas/` is a copy of the [UI canvas](https://claude.ai/artifact/HvkvRgSkZwxdAQTs1vQgFb). The copies in this repository are the ones to keep current.

Implementation work is tracked in Linear, team [`BRA`](https://linear.app/fdatoo/team/BRA), one project per milestone.

See [Running CI locally](ci.md) for the commands used by the branch-push checks.
