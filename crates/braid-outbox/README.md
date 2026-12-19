# Durable outbox subscribers

Share one `braid_outbox::Wake` per instance. Producers can wrap an existing
transactional operation in `wake.after_commit(db.some_write(...)).await`.
The method returns the original result and broadcasts a hint only after
confirmed commit. The hint has no payload or delivery guarantee. A direct
write, lost reply, or crash before notification is recovered by polling.

Start one `wake.subscribe(id, batch).run(...)` task per stable internal
subscriber ID. Startup drains saved history before waiting. Because the
receiver is installed before the first read, a commit between an empty read
and the next wait can still wake it. The poll interval is monotonic. Do not
use browser connection IDs for durable subscribers.

Each handler receives rows in sequence order. Finish the durable effect
before returning `Ok(())`, and use the event sequence as an idempotency key
within the subscriber. For a projected table, commit the processed key
in the same transaction as the projection update. The framework checkpoints
the whole successful batch in a separate transaction. A crash or error
after any effect and before that checkpoint can replay the batch. Resolve a
lost checkpoint reply by reading the cursor on the next attempt. The owner
supervises the task, reports errors and decides when to retry. If the cursor
expired, a rebuildable consumer can refetch
state and checkpoint the `resume_after` captured at the failed read; the
handler must tolerate overlap with events committed during the rebuild.
Consumers that cannot rebuild must never silently skip an expired prefix.

Call `Db::prune_outbox` from maintenance with the complete configured
subscriber roster, including paused and not-yet-initialized workers. Use
the same roster that starts the subscribers. A missing required checkpoint
blocks pruning, and all persisted cursors protect history even if omitted
from the roster. Add a new consumer to the roster before enabling it. An
existing consumer can be paused without losing replay, but removing it from
the roster does not retire its durable cursor.

Each prune is a bounded transaction that can remove only the acknowledged
prefix older than the configured number of most recent positions. This is
a sequence window, not a duration; bursts can shorten time covered by the
window. The chosen window and maintenance schedule belong to server
wiring. Audit history is independent.

`live::Live` serves ephemeral browser subscriptions separately from internal
effects. Browser stream IDs are scoped to the viewer and never checkpoint
against the outbox. Each stream holds one bounded replay page and polls the
outbox for commits that did not publish a wake hint. The caller must resolve
the original browser session and current account before every frame;
`live::Stream` makes the authorization decision before yielding that frame.
