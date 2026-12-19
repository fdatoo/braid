# Issues and planning

Issues are per repository, numbered with the repository prefix, and deliberately close to Linear’s model.

| Field | Values |
| --- | --- |
| Status | Backlog, Todo, In progress, In review, Queued, Done, Canceled |
| Priority | None, Low, Medium, High, Urgent |
| Assignee | A person or an agent. An agent assignee records the person it works for. |
| Labels | Per repository, colored |
| Cycle | Per repository, fixed length from `repo.toml`, numbered |
| Estimate | Optional points |
| Relations | Parent and sub-issues, blocks, duplicate |
| Links | Branch, pull requests, sessions |

**Automation.** Status follows the work, driven by outbox events: a linked branch receives a push (In progress), a linked pull request requests review (In review), enters the queue (Queued), merges (Done). Each automatic move writes an activity entry that names its cause, as on the issue artboard (“Status moved to In progress when the session pushed a branch”). Manual changes always win until the next event.

**Lists and views.** The list groups by status, priority, assignee, cycle or label, orders by priority, updated or created, and renders as list or board. Filters cover status, assignee (including “is an agent”), priority, labels, cycle, “has a live session” and “has a pull request”. A filter set can be saved as a view. Views also exist for pull requests, which is how sidebar entries like “Stale reviews” and “Failing on main” work. The pull request list’s tabs (needs my review, mine, from agents, all open, closed) are built-in views. Bulk actions apply one change to a selection in one transaction.

**Cross-repository pages.** Inbox, My reviews, My issues and Sessions in the sidebar query across every repository the viewer can read, filtering per item.

**Comments and activity** use the same composer, markdown pipeline and mention handling as pull requests. Attachments are blobs owned by the issue.

**Empty states.** “No issues match” computes how many issues match with each single filter removed, to offer the right “Remove filter” action.
