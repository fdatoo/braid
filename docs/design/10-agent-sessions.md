# Agent sessions

A session is a durable record of one agent working on one repository for one person, or for the repository itself in the case of a review session. Braid hosts the record, enforces what the agent may do to refs, and speaks one protocol to every agent.

## Model

- `sessions(id, repo, agent, principal, mode, origin, state, branch_scope, grants, runner, started, ended, end_reason)`. IDs display as `s-2304`.
- **Mode** is `work` (can edit and push within its grants), `ask` (read-only, short time limit, no push) or `review` (read-only, started by Braid for a landing rule, ends with a verdict).
- **Origin** links to what started it: an issue, a pull request, a file and line, a failed job, an ejection, a restack conflict or a blank prompt.
- **State** is `queued` (waiting for a slot), `starting`, `working`, `waiting` (on a permission request or a reply), `ended`. `end_reason` is typed: `completed`, `stopped`, `failed`, `runner_lost`, `timeout`, `limit`.
- **Events** are an append-only sequence per session: `prompt`, `message`, `plan`, `tool_call` (read, edit with diff, run with output and exit code), `permission_request`, `permission_result`, `push`, `pull_opened`, `usage` (context percentage, time), `state`. The session screen renders one component per event kind.

## One protocol: ACP

Braid talks to agents with the [Agent Client Protocol](https://zed.dev/acp), the open, Apache-licensed protocol that Claude Code, Codex and others already implement directly or through adapters. Braid plays the client role an editor normally plays (D9).

- **Hosted.** The runner starts the agent’s ACP adapter inside the sandbox and bridges its stdio to the server over the runner protocol. Braid sends prompts, replies and interrupts, and receives plan updates, tool calls and permission requests, which it stores as session events.
- **Attached.** An agent running elsewhere (Tandem, or Claude Code on a laptop through `braid session attach`) authenticates with a token that has `sessions:attach`, opens an event stream for commands and POSTs the same ACP messages. It chooses which events to publish, and the session page says it publishes its work log and not its chat.
- **Capabilities** are negotiated at start and stored on the session: takes replies, can be interrupted, can resume. The session page enables the reply box, Interrupt and Resume from these flags. The start-session picker shows them per agent.

`agents.toml` lists agents: name, kind (`hosted` or `attached`), the adapter image and command for hosted agents, and the default. API keys for hosted agents are instance or repository secrets, injected only into that agent’s sandbox. A missing or expired key makes the agent “Unavailable” in the picker with the reason.

Braid contains no model client of its own. Every feature that needs a model (ask mode, agent replies in review threads, “write from commits”, release notes from merged pull requests, the failure explanations on the batch drawer and pipeline run) is an `ask` session against the repository’s default agent with a fixed prompt template and a typed result. If no agent is configured, those controls are hidden and everything else works.

## What Braid enforces

The session page’s “Enforced by Braid” panel lists rules Braid applies itself. For hosted sessions that is all of them. For attached sessions only the first three can be enforced, and the panel says so.

| Rule | Where it is enforced |
| --- | --- |
| Branch scope (for example `jonas/*`) | receive-pack, per ref, from the session credential’s grants |
| Push: allow, ask or never | receive-pack |
| Merge: by rule only | A session may enable auto-merge on its own pull request when policy allows. Braid enqueues and merges once the landing rules are met. A session credential has no jump, bypass, emergency merge or settings actions, and cannot supply evidence for its own change. |
| Network: off or allowlist | Sandbox |
| Secrets: none or named | Sandbox |
| Time limit and concurrency | Scheduler |

A session’s grants are always a subset of its principal’s permissions, re-checked on every request. Revoking the person’s access ends what the session can do at once (WA-5).

## Push approval

When a session with “push: ask” pushes, receive-pack runs every check as usual and promotes the pack, but does not commit the ref. It records a `push_hold(session, ref, old, new, pack)` and a `permission_request`, and answers the client with a per-ref status of “held for approval” (D10). The session moves to `waiting`, and the principal gets an inbox item and a card on the session page showing branch, commit count and diff.

- **Allow once** commits the held ref update with cause `push`, actor the session, and “allowed by jonas” in the attestation. The agent does not push again. It receives an event saying the push landed.
- **Always for this branch** also adds a grant so later pushes to that branch commit directly.
- **Deny** discards the hold and tells the agent.

The hold is bound to the exact new OID. If the branch moved in the meantime, allowing fails cleanly and the agent is told to push again. Holds expire after 24 hours. A new repository sets push to allow inside the session’s branch scope, so a hold is the exception and not a step in every session. Pushes outside the scope are always refused.

## Lifecycle

- **Start.** From the command menu, an issue (assigning an agent starts a session), a pull request, a file line, a failed job, an ejection or a restack conflict. The picker shows the starting rules (“jonas/\*, push: ask, network: off”) with a Change control limited to what policy allows.
- **No capacity.** If all session slots are busy, the session is queued with an estimate from running sessions’ time limits.
- **Interrupt** cancels the agent’s current turn. **Stop** ends the session and destroys the sandbox. The confirmation says that unpushed edits are lost and offers to delete the branch.
- **Runner lost.** If the lease expires, the session ends with `runner_lost`. The session page lists what survived (the branch as last pushed, the work log up to the last event) and what did not (uncommitted edits).
- **Resume** starts the agent on another runner from the branch, with the stored work log as context, in the same session record. **Start over** begins a new session on the same branch.
- **Opening pull requests.** A session opens pull requests through the API with its session credential. If policy allows, it may open a stack.

## Agents driving the UI

ui-sdk’s agent bridge lets an agent operate Braid’s web UI through named parts. This runs in the person’s browser with the person’s web session, so it needs no backend feature beyond the normal API. It ships last and is off by default.
