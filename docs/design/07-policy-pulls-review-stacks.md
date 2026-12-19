# Policy, pull requests, review and stacks

A pull request is a head branch, a base branch and a history of revisions. Everything the UI shows about it (mergeable, checks, landing evidence, queue position) is derived from current refs and rows at read time, and one field, `mergeState`, drives the merge box.

## Policy: settings as files

Repository settings are TOML files under `.braid/` on the default branch. The settings screen is an editor for them.

| File | Settings section | Holds |
| --- | --- | --- |
| `repo.toml` | General | Description, default branch, issue prefix, feature switches, cycle length |
| `review.toml` | Pull requests | Merge methods, landing rules (evidence by path, size, class and author), dismiss on new commits, require resolved threads, code owners on or off, delete branch after merge |
| `owners` | Pull requests | Path patterns to reviewers |
| `stacks.toml` | Stacks | Queue as unit or layer by layer, failure handling, auto-restack, conflict routing, review diff, keep evidence, depth limit, agents may open stacks |
| `queue.toml` | Merge queue | Shape, lanes, check tiers, retries, failure handling, time limit, jump rights, freeze windows, dry run |
| `branches.toml` | Branches | Patterns with who can push, what merges through, force push, signed commits |
| `agents.toml` | Agents and sessions | Configured agents, who can start sessions, branch scope, push rule, network, concurrency, time limit, attached agents |
| `pipeline.toml` | Pipelines | Jobs, triggers, cancel superseded, environments and their release rules, fork run approval |
| `notify.toml` | Notifications | Who hears about ejections, a failing default branch and waiting sessions |

Access lists, secrets, deploy keys, webhooks and the queue’s pause switch are stored in the database, because they are either secret or must change without a commit.

Rules for policy (D15):

- **Policy is read from the default branch only.** A pull request cannot change the rules that judge it. The policy version is the tree hash of `.braid/` at the default branch tip.
- **Policy is validated before it can land.** Each file has a schema and semantic checks, for example a lane with no required checks is invalid (MQ-22). If an invalid policy does reach the default branch through an emergency merge, the last valid version stays in force and maintainers see a banner.
- **Saving in the UI commits through the config lane.** “Review 2 changes” shows the TOML diff. Saving builds a commit that touches only `.braid/`, validates it, and lands it on the default branch through a built-in queue lane that runs validation but no pipelines. Only maintainers can do this. If the branch moved and the edit no longer applies, the save fails with the “main moved since you opened this page” toast and keeps the form state.
- **Anyone else proposes policy in a pull request.** A pull request that touches `.braid/` needs a maintainer’s approval regardless of other rules. This is a built-in landing rule that policy cannot remove or weaken, so no agent and no rule set can admit a change to the rules.
- **Every path that changes a setting uses the same check.** There is no push option, import field or API side door for settings (AD-3).

## Branch rules

`branches.toml` is an ordered list of patterns, and the first match wins. Each rule sets who may push directly (nobody, maintainers, a named user and their sessions through the `{user}/*` placeholder, or anyone with write), whether changes must merge through the queue, whether force push is allowed, and whether commits must be signed. The rule is evaluated per ref in receive-pack and in every Braid-initiated ref update. The default policy for a new repository protects the default branch (nobody pushes, queue required) and gives each member `{user}/*`.

## Pull request model

- **Identity.** Number from the repository’s pull request allocator, shown as `#1284`. Issues use a separate allocator with the repository prefix, shown as `BRD-421` (D25).
- **Revisions.** Every push to the head branch or move of the base creates a `pull_revision(head, base, merge_base, diff_id)`. `diff_id` is a hash of the canonical diff between merge base and head: per file, the path, mode and patch content with context removed. Two revisions with the same `diff_id` present the same change to a reviewer.
- **States.** `draft`, `open`, `queued`, `merged`, `closed`. Close and reopen keep refs pinned so comments always resolve (RS-4).
- **Links.** Issues named with “Closes BRD-412” in the description, the session that authored it, and the stack it belongs to.
- **Authorship.** `author` is the actor. For a session it reads “Claude Code for jonas” and records both agent and principal.

## Review

A review is a batch of pending comments plus a verdict: comment, approve or request changes. Pending comments are private drafts until submitted. Comments anchor to `(commit, path, side, line range)` and are re-anchored onto later revisions by diff mapping, falling back to “outdated” when the lines are gone. A comment can carry a suggestion, and “Apply suggestion” makes a web commit on the head branch as the person who clicked.

Threads resolve and reopen. “Viewed” marks are per person, per file, per blob hash, so a file becomes unviewed when it changes. Review requests come from the author, from `owners` and from stack rules.

Mentioning an agent in a comment (`@Claude Code can you check?`) starts a read-only ask run scoped to that thread, and the agent’s reply is posted as a comment by the agent on behalf of the person who mentioned it.

## Landing rules and evidence

A landing rule says what evidence a change needs before it may enter the queue. Rules live in `review.toml`. A person’s approval is one kind of evidence, and it is required only where a rule asks for it (D41).

```toml
[[rule]]
id = "default"
match = { paths = ["**"] }
require = { checks = "queue", agent_reviews = 1 }

[[rule]]
id = "large-agent-change"
match = { author = "agent", changed_lines_over = 800 }
require = { human_reviews = 1 }

[[rule]]
id = "outside-contributor"
match = { author = "fork" }
require = { human_reviews = 1 }
```

- **Matching.** A rule matches on paths, change size (lines or files), change class (dependency manifests and lockfiles, schema migrations, pipeline files) and author kind (person, agent, fork). The server computes size and class from the diff.
- **Combining.** Every matching rule applies and the requirements add up, so a narrow rule can only tighten a broad one. The merge box lists each rule that matched and what it still needs.
- **Evidence kinds.** `checks` (named checks, or `"queue"` for the lane’s pre-queue set), `agent_reviews` (approving reviews from review sessions) and `human_reviews` (approving reviews from people, optionally limited to owners of the touched paths).
- **Floor.** Every change needs at least one passing required check. A rule set that would admit a change on no evidence is invalid and cannot be saved (MQ-22).
- **Built-in rule.** A change that touches `.braid/` needs a maintainer’s approval. Policy cannot remove or weaken this rule (D15).

A new repository starts on the “Agents land” preset shown above: checks plus one independent agent review for ordinary changes, and a person for large agent changes, outside contributors and policy (D45). Two other presets ship. “Person on risk” adds a person for dependencies, migrations and pipeline files. “Person always” requires one human review on every change.

An evidence row stores `(pull, kind, provider, head_oid, diff_id, base_ref, policy_version)`. It counts toward a rule only while all of these hold (D12):

- `base_ref` equals the pull request’s current base branch. Retargeting voids evidence (MQ-10), with one exception: when a stack parent merges and Braid retargets the child to the parent’s own base, the evidence carries over if the `diff_id` is unchanged.
- `policy_version` matches for the fields that affect landing (`review.toml`, `owners`, the branch rule). A policy change that tightens a rule voids the evidence that rule relied on.
- With “dismiss evidence on new commits” on, which is the default: `diff_id` equals the current revision’s `diff_id`. A rebase or restack that changes no lines keeps the evidence. Any change to the reviewed lines voids it (MQ-11).
- With it off: the evidence survives new commits, as the setting says.
- The provider is independent of the author. A person cannot supply evidence for a change they wrote, and a session cannot supply evidence for a change it wrote. A person may review a change written by an agent acting for them.

The rule a piece of evidence satisfies is derived on the server from policy and never read from the request (MQ-12). Trust for running pipelines is separate and attaches to commits, described under pipelines.

## Review sessions

An agent review comes from a review session: a read-only session that Braid starts itself when a rule asks for one. The author never starts it and cannot prompt it. It runs the reviewer agent named in `agents.toml` with a prompt template read from the default branch, receives the change as data, has no push, no secrets and no network, and ends by submitting a review with a verdict. Its actor is the repository’s reviewer, not a person (D42).

Policy can require that the reviewer be a different agent from the author (`different_agent = true`, which the default preset sets when more than one agent is configured). A new revision with a new `diff_id` starts a new review session. A request for changes from a review session blocks as a person’s would and goes to the author. For a session author it arrives as the next prompt.

A reviewer agent reads text the author wrote, so it can be talked into approving. Its approval therefore never stands alone: required checks always apply, policy sits behind the built-in rule, secrets sit behind environments, and everything admitted without a person is listed for a person afterwards.

## Review after landing

Every merged change records the rules that admitted it and the evidence rows used. The pull request shows “Landed by rule” with those rule IDs. A change that landed with no human evidence is unread. Maintainers get a “Landed, unread” view in the inbox, grouped by day, where each item opens the diff and offers Mark read, Comment and Revert (D43).

Revert builds the exact inverse commit on the server and opens a pull request for it. A pull request whose diff the server verifies as the exact inverse of a landed change needs only the required checks, and it enters at the front of its lane. With `auto_revert = true`, the default, a red default branch attributed to a batch that landed without human evidence makes Braid open and queue that revert itself and tell the author.

## Mergeability and the merge box

`mergeable(pull, now) -> MergeState` is the one predicate. It is called to render the merge box, at enqueue and inside the merge transaction (MQ-6).

| `mergeState` | Condition | Primary action |
| --- | --- | --- |
| `blocked_evidence` | A landing rule still lacks evidence, or changes are requested | Enable auto-merge |
| `blocked_checks` | Required pre-queue checks running | Enable auto-merge |
| `failing_checks` | A required check failed | Fix with agent, re-run failed |
| `ready` | Everything clear | Add to merge queue |
| `queued` | In a lane, with position and batch | Open queue, remove |
| `queued_dry_run` | In a dry-run lane | None. Result is reported. |
| `ejected` | Removed with a typed reason | See failure, start a session to fix, requeue |
| `conflicts` | Three-way merge with base has conflicts | Resolve, ask an agent |
| `behind` | Base moved, no conflicts | Add to merge queue. Update branch is optional. |
| `queue_paused` | Lane paused or frozen | Queue anyway (tests now, merges on resume) |
| `merged`, `closed` | Terminal | Delete or restore branch, revert, reopen |

Auto-merge is the single name for “enter the queue when ready” on both single pull requests and stacks (D11). It is stored as an `auto_merge` row with the actor who enabled it. When the predicate turns true, Braid enqueues as that actor, and only if that actor still has the right to (MQ-13). The canvas labels single pull requests “Merge when ready”. Those labels change to “Auto-merge” when the screens are built, and the CLI is `braid merge 1284 --auto`.

A session may enable auto-merge on a pull request it wrote when `agents.toml` allows it, which the default preset does. Braid then enqueues and merges once the landing rules are met. The session itself never moves a protected branch.

The merge options menu holds squash, rebase and merge commit (as policy allows), “Jump the queue” for those allowed, and “Merge now, bypass the queue” for instance admins.

## Conflict resolution in the browser

The conflicts screen loads the typed conflict list from the merge engine, one entry per hunk with ours, theirs and base text. The person picks ours, theirs, both or edits by hand. “Commit merge” sends the resolutions, and the server rebuilds the merged tree from objects, verifies no conflict markers remain in files that had conflicts, and makes a merge commit on the head branch. Nothing touches the base branch. “Hand to an agent” starts a session scoped to that branch with the conflict list as its prompt.

## Stacks

A stack is an ordered chain of pull requests in which each layer’s base branch is the head branch of the layer below, and the bottom layer’s base is a normal branch.

- **Creation.** Opening a pull request whose base is another open pull request’s head branch creates or extends a stack. The compare page shows “Stacked on #1284”. `braid stack` and sessions (when `agents_may_open_stacks` is on) create stacks explicitly. Depth is capped by policy.
- **Review diff.** A layer’s Files tab compares it with its parent layer by default, so each layer shows only its own change. Policy can switch this to the base branch.
- **Shape edits.** Add a layer above, insert below, move a layer, unstack (retarget to the stack’s base). “Split this layer with an agent” starts a session that proposes new layers. Every shape edit is a planned sequence of rebases executed as one multi-ref transaction.
- **Auto-restack.** When a parent’s head moves or a parent merges, `braid-stacks` plans a rebase of each layer above onto its new base. Braid performs the rebase in-process and force-updates the child branches in one ref transaction with cause `restack`, acting for the stack’s author. Checks re-run on the new heads.
- **Restack conflicts.** If a layer does not rebase cleanly, the restack stops at that layer. The layer keeps its old commits, its previous base is pinned under `refs/braid/stack/`, layers above wait, and the pull request shows “Restack paused”. The author, the authoring agent or both are told, as policy says. Options are hand to an agent (a session with push access to that one branch), resolve in the browser, or later. Braid never resolves code on its own.
- **Parent merged.** The child is retargeted to the parent’s former base and restacked onto the merge result.
- **Auto-merge stack.** Arms every non-draft layer from the bottom up to the chosen layer. Nothing enters the queue until every armed layer has the evidence its landing rules ask for and is green. Then the armed layers enter as one unit. Draft layers at the top stay out and are retargeted when the layers below land. Evidence for one layer never counts for another.

How a stack behaves inside the queue is covered in the next section.
