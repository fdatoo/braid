# Braid

Braid is a self-hosted forge. One Rust binary hosts Git, review, stacked pull
requests, a merge queue, issues, pipelines and agent sessions, and serves a
Solid web app. Linear team `BRA` tracks one project per milestone, M0 to M9.

## Start with the assignment

1. Read the issue or the orchestrator's handoff. Identify the acceptance
   criteria, scope exclusions, assigned workspace and shared files. If you
   cannot access Linear, ask the orchestrator for missing issue text.
2. Use `docs/README.md` to find the relevant sections, decisions and
   invariants. Read the named rows in `docs/ledger.md`. For UI work, locate
   the artboards in `design/artboards.toml`.
3. Read the nearest comparable implementation, its callers and its tests.
   Reuse established vocabulary and patterns where they fit. For new code,
   sketch the call site and the failure case before choosing an abstraction.

Load the relevant OpenCode skills when available. Use `braid-architecture`
for boundaries and state changes, `braid-verification` for test strategy and
acceptance, and `braid-design-system` for UI work. Accepted design decisions
take precedence over skill summaries and older examples.

## Write beautiful Rust

Aim for the smallest idiomatic implementation that makes the invariant
obvious. A reader should be able to see who owns the data, where state
changes and how failure propagates. Prefer clarity over line count.

- **Start at the call site.** Use domain nouns for types and precise verbs
  for operations. Prefer `lane.pause()` to `set_lane_paused(lane, true)`.
  Give a boolean argument a name or a domain type when its meaning would
  otherwise require opening the definition.
- **Model valid states.** Use enums with variant-specific data for mutually
  exclusive states, newtypes for IDs that must stay distinct, and constructors
  for invariants. Keep fields and helpers private until a caller needs them.
- **Keep control flow direct.** Use `?` for propagation, `let ... else` for
  early exits and exhaustive `match` for domain decisions. Prefer a short
  iterator chain for a transformation and a loop when order, mutation or
  early termination carries the meaning. Give a tricky predicate a name.
- **Make ownership deliberate.** Borrow for inspection, move when ownership
  transfers, and take `&str` or `&[T]` when a view suffices. Before adding
  `.clone()`, `Arc` or a lock, check whether a smaller borrow scope or a
  different data flow solves the problem. Keep intentional copies when
  they simplify ownership at acceptable cost.
- **Make failures useful.** Distinguish absence, rejection and infrastructure
  failure where callers need different responses. Preserve error sources
  and add context at boundaries. Avoid panics on input, I/O and ordinary
  races. If a panic relies on an invariant, explain why it holds here.
- **Keep abstractions earned.** Implement the ports the design calls for.
  Elsewhere, start with a concrete type or a free function. Extract a helper
  when it names a meaningful operation or centralizes a rule. Avoid pass-through
  layers, speculative extension points and generic bounds with no caller.
- **Spend words on intent.** Document public contracts, ordering constraints
  and surprising tradeoffs. Delete comments that narrate the next line.
  Use standard derives and library operations when they express the same
  semantics as handwritten code.

Before handoff, read the diff once for deletion. Remove redundant conversions,
temporary collections, duplicate validation and incidental churn. Look for a
simpler way to express the same behavior. Preserve checks at distinct trust
boundaries and tests that demonstrate the contract.

## Preserve the architecture

See `docs/design/03-system-architecture.md` and
`docs/design/02-fixed-decisions-and-invariants.md`. An exception requires
an accepted decision in `docs/design/19-decisions.md`.

- **Pure cores.** Keep refs, queue, pulls, authorization and other domain
  decisions synchronous and deterministic. Use pure queries or transitions
  such as `step(&mut State, Event) -> Vec<Effect>`. Time arrives as input.
- **Explicit I/O.** Use the designated ports and `braid-rt` abstractions.
  Keep ambient time, randomness, files, sockets and HTTP in their permitted
  adapters. Keep Tokio out of the shared shell. The simulator runs that
  same shell with virtual time.
- **Live authorization.** Use default-deny `authz::decide`. Declare every
  route through the macro with an `Action` and a resource loader. Scope
  lookups to their parents, as in `get_comment(repo, pull, id)`.
- **Atomic writes.** Authenticate and authorize, prepare slow work outside
  the transaction, then recheck mutable preconditions at commit. One short
  domain operation persists state and outbox rows together. Subscribers
  consume committed rows. Never hold the writer across network I/O.
- **Storage contracts.** Express atomic domain operations in `Db`. Run one
  conformance suite across backends with `braid-db-mem` as the reference.
  Use `Repo` for domain access to revisions. Route every ref move through
  `RefStore::commit`, including web edits and queue landings.
- **Public API.** The Solid client renders typed content, server state and
  allowed actions. Keep business rules on the server.

## Prove the change

Write tests before or with the behavior. For a new core, establish its
reference model, properties and simulator workload before shell code.
For a bug, demonstrate the failing case on the previous behavior when
practical. Test observable outcomes, including what must remain unchanged
on failure.

Use `docs/design/14-correctness-program.md` to select evidence. Use DST for
faults and scheduling, PBT against independent models, DIFF against stock
Git, ADV for boundary fixtures and LOAD for budgets. Model the queue in
TLA+ before its Rust core. Explain any loosening of a performance budget.

Every owned ledger row needs at least one passing test tagged with its ID,
such as `#[test] fn wa_5_revoked_lfs_token_fails()`. Check that the test
actually ran and would catch the regression.

Use the repository's pinned toolchain and CI commands. For Rust, check
formatting, run Clippy with the workspace policy and run focused tests
while iterating. Fix the cause of warnings. Keep any necessary lint
exception narrow and explain it. Before integration, verify the full
required suite against the candidate that will land. Report skipped,
missing and failing checks separately.

## Match the design

`design/artboards.toml` maps `design/canvas/` to routes and milestones
and records pending changes in `canvas_todo`. Follow accepted decisions
where the canvas is stale and update affected artboards with the screen.
Ship `design/canvas/braid.css` unchanged. Use its tokens, `data-slot` and
state attributes. Check keyboard behavior, loading, empty and error states,
visual comparison and accessibility against the matching seeded artboard.

## Resolve uncertainty and hand off

Decide ordinary implementation details locally. If a gap affects a shared
contract, invariant, scope or user-visible behavior, pause the affected
work. Give the orchestrator the question, sources consulted, options and
your recommendation. Continue independent work where possible.

The orchestrator owns Linear updates and integration. Raise unresolved
owner decisions on the issue and wait for the answer before committing
to that design. Record accepted architectural decisions with the next
available D number in `docs/design/19-decisions.md` in the same change.

Implementers report the diff, checks actually run and remaining risks.
Reviewers check the candidate against the original criteria and identify
concrete defects or needless complexity. Explain the simpler equivalent
when requesting a simplification. Keep matters of taste optional.

Mark an issue Done only after independent review, passing acceptance and
ledger tests, the full required suite passing and the change landing.

## Writing

Use plain prose and sentence-case headings in commits, comments, docs and
PR descriptions. Avoid em and en dashes. Reserve bold for labels readers
look up. Omit tool attribution trailers from commits.
