# Screen coverage

Every artboard on the canvas maps to a route or overlay, the backend features it reads and writes, and the milestone that delivers it. Milestones M0 to M9 are defined in the next section. The six design-system sheets map to `braid.css`, `components/ui/` and the gallery route in M0, and the five type-option boards are a closed decision.

| Page | Artboard | Route or overlay | Backend it needs | Milestone |
| --- | --- | --- | --- | --- |
| Shell | Inbox | `/inbox` | Notifications with done and snooze, subject loaded through the normal API, inline review actions and push approval | M2, kinds added through M7 |
| Shell | Inbox, empty | `/inbox` | Counts of the viewer’s queued changes and running sessions | M2 |
| Shell | Search | `/search?q=` | Code trigram index, full-text for issues, pull requests and commits, qualifiers, per-kind counts | M5 |
| Shell | Command menu | Dialog | Command registry on the client, name search for navigation, per-subject allowed actions | M0, grows each milestone |
| Shell | Command menu, ask | Dialog page | Ask sessions, streaming events, post as comment, suggest, continue in session | M6 |
| Shell | Command menu, start session | Dialog page | Agents from policy with capabilities and availability, starting rules | M6 |
| Shell | Keyboard shortcuts | Dialog | None. Reads the command registry. | M0 |
| Shell | Toasts | ToastRegion | Action results, undo for enqueue, the emergency-merge warning, settings conflict | M0, kinds added per milestone |
| Repository | Code | `/:repo/tree/:ref/*` | Tree listing with last commit per entry, README render, branch and tag counts, languages, stars, open-work counts, default branch check state | M1 |
| Repository | File | `/:repo/blob/:ref/*` | Blob with tokens, file tree, blame, path history, permalinks | M1. Start session on a line in M6. |
| Repository | Commits | `/:repo/commits/:ref` | Paged log with author and path filters, verification and agent badges, batch markers from the ref log | M1. Markers in M4. |
| Repository | Commit | `/:repo/commit/:sha` | Commit, diff, signature or attestation, checks, linked pull request and session | M1 |
| Repository | Branches | `/:repo/branches` | Refs with ahead and behind counts, linked pull request and session, protection from branch rules, create and delete | M1 |
| Repository | Releases | `/:repo/releases` | Releases, drafts, assets, signature check, notes from merged pull requests | M8 |
| Repository | Empty repository | `/:repo` | Clone URLs for SSH, HTTPS and CLI, add README as a web commit, import, start with an agent | M1. Import in M8, agent in M6. |
| Repository | New repository | `/new` | Name check with suggestions, visibility, README, default queue policy, license file | M1 |
| Issues | Issues | `/:repo/issues` | Grouped, filtered, ordered lists, cycles, bulk actions, live session badge | M5 |
| Issues | Issue | `/:repo/issues/:id` | Issue, sub-issues, activity, links to branch, pull request and session, agent status line | M5. Agent line in M6. |
| Issues | New issue | Dialog | Create with properties and attachments, optional session start | M5 |
| Issues | Filter and display | Popovers | Filter fields, saved views, list or board, grouping, ordering, visible properties | M5 |
| Issues | Assign picker | Combobox | People with availability, agents with kind and starting rules | M5. Agents in M6. |
| Issues | No results, no issues | `/:repo/issues` | Match counts with each filter removed | M5 |
| Pull requests | Pull requests | `/:repo/pulls` | Built-in and saved views, groups by review state, stack groups, queue state per row | M2. Queue rows in M4, stacks in M7. |
| Pull requests | Pull request | `/:repo/pulls/:n` | Timeline, threads, agent replies, suggestions, properties rail, checks, merge box | M2. Agent replies in M6. |
| Pull requests | Files tab, split view | `/:repo/pulls/:n/files` | Paged diff with tokens, viewed marks, pending review comments, suggestions | M2 |
| Pull requests | Submit review | Popover | Review with verdict and pending comments | M2 |
| Pull requests | New pull request | `/:repo/compare/:base...:head` | Compare, mergeability, stack detection, suggested reviewers from owners, write from commits, draft, create with auto-merge | M2. Stack line in M7, write from commits in M6. |
| Pull requests | Merge box, every state | Component | `mergeState` and allowed actions | M2 for review states, M4 for queue states |
| Pull requests | Resolve conflicts | `/:repo/pulls/:n/conflicts` | Typed conflicts, resolutions, server-built merge commit | M2 |
| Stacks | Stacked pull request | `/:repo/pulls/:n` | Stack with layer states, parent-relative diff, auto-merge range | M7 |
| Stacks | Stack actions | Menu | Auto-merge up to a layer or whole stack, add, insert, move, split with agent, restack, unstack | M7 |
| Stacks | Restack conflict | `/:repo/pulls/:n` | Paused restack, colliding hunks, hand to agent, resolve, later | M7 |
| Stacks | Stack in the queue | `/:repo/queue` | Stack entries, tested at top, bisect by layer | M7 |
| Merge queue | Merge queue | `/:repo/queue` | Lanes, batches with states and checks, entries with reasons, policy summary, daily stats, recent merges and ejections | M4 |
| Merge queue | Paused, dry run, failing, empty | `/:repo/queue` | Pause with reason, default branch health, revert, dry-run lanes, held batches | M4 |
| Merge queue | Batch drawer | Drawer, `?batch=` | Batch history, current run, log tail, eject, retry, failure explanation | M4. Explanation in M6. |
| Merge queue | Jump confirm | AlertDialog | Jump impact estimate, reason | M4 |
| Sessions | Sessions | `/:repo/sessions` | Sessions by state, slot usage, filters | M6 |
| Sessions | Session, live | `/:repo/sessions/:id` | Event stream, reply, interrupt, stop, permission request, plan, enforced rules, usage | M6 |
| Sessions | Session, failed | `/:repo/sessions/:id` | End reason, what survived, resume, start over | M6 |
| Sessions | Stop confirm | AlertDialog | Stop with optional branch delete | M6 |
| Pipelines | Pipelines | `/:repo/pipelines` | Runs by trigger, runner counts, manual run | M3 |
| Pipelines | Pipeline run | `/:repo/pipelines/:run` | Jobs graph, live log, artifacts, re-run failed, fix with agent | M3. Agent in M6. |
| Settings | Repository settings | `/:repo/settings/:section` | Policy read with schema, TOML diff preview, save through the config lane, access, secrets, webhooks, danger zone | M1 for General, Branches, Access, Danger zone. Other sections with their milestone. |
| Settings | Account settings | `/settings/:section` | Profile, notification matrix, keys, tokens, connected agents, two-factor, passkeys, sessions | M1. Notification matrix in M2, connected agents in M6. |
| Settings | New token | Dialog | Token created once, hash stored | M1 |
| Settings | Delete repository | AlertDialog | Deletion summary, typed confirmation | M1 |
| Sign in | Sign in, with error | `/login` | Password sign-in with lockout, passkey, OIDC, invite-only notice | M0. OIDC in M8. |
| Sign in | Two-factor | `/login/2fa` | TOTP, recovery codes, trusted browser | M0 |
| Sign in | Approve CLI or agent | `/login/device` | Device grant with client details and scopes | M1 |
| Sign in | First-run setup | `/setup` | Setup token, admin, URLs, runner probe, agents | M0 for steps 1 and 2, M3 for runners, M6 for agents |
| System | 404 | Catch-all | Uniform not-found, suggestions limited to readable repositories | M0 |
| System | 403 | In place | Typed forbidden with who can grant access | M0 |
| System | 500 | ErrorBoundary | Typed errors with request ID | M0 |
| System | Offline | Banner | Event stream state, local drafts | M0 |
| System | Loading, list | Suspense fallback | None | M0 |
| System | Loading, pull request | Suspense fallback | Streamed, paged diff | M2 |
| System | Signed out | Dialog | Re-authentication that keeps drafts | M0 |
| System | Start session unavailable | Dialog page | Slot usage and estimate, agent availability reasons, queued sessions | M6 |

Two things the canvas shows that 1.0 does not build: the Wiki switch in General settings, which is removed, and anything federation-related, which appears only as sample issue text.

Landing by rule adds screens and states the canvas does not have yet: the landing rule editor, the matched-rules list in the merge box, the “Landed, unread” inbox view, review sessions on a pull request, and environments in Pipelines settings. They are listed under canvas updates at the end of this doc and are built in the milestones named in the sequencing table.
