# Front end

The web app is a static Solid 2 bundle embedded in the `braid` binary and served by `braid serve`. It talks only to the public API and the event stream. The canvas’s front-end map is the source layout, and `braid.css` ships unchanged as `web/src/styles/braid.css`.

## Stack

| Concern | Choice |
| --- | --- |
| Framework | `solid-js` 2 and `@solidjs/web` 2 |
| Build | Vite 8 with `@solidjs/vite-plugin`, and `optimizeDeps.exclude: ["@ui-sdk/core"]` as ui-sdk’s docs require |
| Primitives | `@ui-sdk/solid` and `@ui-sdk/core` for every control and overlay, wrapped one file each in `components/ui/` |
| Routing | `@solidjs/router`, one route file per screen artboard |
| Styles | `@ui-sdk/core/layer.css`, then `@ui-sdk/core/web.css`, then `braid.css`. Tokens only. State styled through `data-slot` and state attributes, never classes. |
| Type | Atkinson Hyperlegible Next and Atkinson Hyperlegible Mono, self-hosted from the binary under the OFL |
| API client | Generated TypeScript client from the server’s OpenAPI document |
| Tests | Vitest for units, Playwright for flows and visual comparison against the canvas |

ui-sdk is in beta. Its version is pinned exactly, and because every primitive is wrapped once in `components/ui/`, an API change in ui-sdk touches one file per primitive.

## Data layer

One small module, `web/src/data/`, sits between the generated client and the routes (D35).

- **Resource cache.** Responses are stored by resource key (`pull:acme/braid#1284`, `lane:acme/braid:main`). Routes read through `createAsync` resources backed by the cache, so navigating back is instant and Suspense fallbacks are the loading artboards.
- **Event-driven freshness.** The app keeps one event stream open. Each route declares the topics it needs, and the module subscribes and unsubscribes as routes mount. An event either patches the cache directly (a session event, a log chunk, a queue position) or marks a key stale and refetches it. No screen polls.
- **Optimistic writes** for cheap, reversible actions (mark viewed, resolve thread, change status, label, assign, mark notification done), rolled back with an error toast on failure. Actions that change refs or queue state are never optimistic. They show a pending state through `data-pending` until the server confirms.
- **Drafts.** Comment, review, issue and pull request drafts are saved to IndexedDB as they are typed, keyed by subject. Pending review comments are also saved on the server. This is what the offline banner (“your drafts are saved on this device”) and the session-expired dialog (“your unsent review and 2 comments are kept”) rely on.
- **Auth expiry.** A 401 from any call opens the session-expired dialog over the current page without unmounting it. Signing in again retries the failed call.
- **Errors.** Each route has an error boundary that renders the 500 artboard with the request ID. A 404 or 403 response renders those artboards in place, inside the shell.

## Merge box

`features/pull/merge-box.tsx` is one component that switches on the server’s `mergeState`. It contains no rules of its own. Its primary button is whatever the server marks as the primary action for that state, and the menu lists the server’s secondary actions, each with an `allowed` flag and a reason when disabled. The same applies to the stack navigator, the queue controls and the session permission card: the server sends the state and the allowed actions, and the client draws them.

For `blocked_evidence` the server also sends the landing rules that matched and, for each, the evidence present and missing. The merge box lists them, so a person can see whether the change is waiting on a check, a review session or a person. A merged pull request shows “Landed by rule” with the rule IDs in the same place.

## Keyboard and commands

Every action is registered once in a command registry with an ID, a label, a scope (global, list, pull request, diff, session), a shortcut and a handler. The registry feeds `useShortcut`, the hints shown on buttons, the shortcuts dialog and the command menu, so the four can never disagree. Sequences such as `G` then `Q` are handled by the registry.

The command menu is a ui-sdk `Command` in a `Dialog` with three pages: commands (scoped to the current subject), ask (Tab), and start session. Ask streams an ask session’s events into the result area and offers the three follow-ups the artboard shows: post as a review comment, suggest the change, continue in a session.

## Diff and code views

The diff view renders server-provided hunks with tokens, in unified or split layout. Files load on demand as they scroll into view, large files collapse behind “load diff”, and long file lists are virtualized, so a 3,000-file change stays responsive. Comment anchors, pending comments, suggestions and “viewed” state attach to hunks by line keys from the server. The blob view uses the same line renderer with blame and history as alternate modes, and line selection that yields a permalink or starts a session on those lines.

## Settings screens

Repository settings load the effective policy as typed JSON together with a schema, and render each section from it. Edits accumulate as a local patch. “Review changes” asks the server to render the TOML diff for that patch, and Save sends the patch with the policy version it was based on. The queue shape preview comes from a preview endpoint that runs the real batcher on a sample lane with the two dial values, so the preview cannot drift from the queue.

The landing rule editor in Pull requests settings edits `review.toml` the same way. It starts from a preset, and a preview endpoint reports which rules the last 50 merged pull requests would have matched, so an owner can see what a rule change would have required before saving it.

## Preferences and accessibility

Theme, density, diff view and reduced motion are stored per device through ui-sdk Preferences, as the account settings artboard says. Light mode is the same stylesheet, because every token is a `light-dark()` pair. Every interactive element is reachable by keyboard, overlays trap and restore focus through ui-sdk, and Playwright runs an automated accessibility check on every route.

## Keeping the app and the canvas in step

- A design-system gallery route (development builds only) renders every wrapped primitive and composite in every state, mirroring the canvas’s design system page.
- Playwright captures each route against seeded fixture data that reproduces the canvas content, and compares it with an exported image of the matching artboard within a tolerance.
- A lint rule bans hex colors outside section 1 of `braid.css`, raw-HTML sinks such as `innerHTML`, and class-based state styling.
- Canvas copy that predates decisions in this doc is updated when its screen is built: “Merge when ready” becomes “Auto-merge”, the Wiki switch is removed from General settings, and the sample repository’s Go files become Rust.
