---
name: braid-design-system
description: Implement or review Braid Solid screens, ui-sdk wrappers, braid.css tokens, keyboard interactions, live resource state, OpenAPI fixtures, accessibility, and visual fidelity to the UI canvas.
---

# Braid design system

Identify the exact artboard, route or overlay, subject, interaction state and milestone. Use the canvas for layout, spacing, typography, content and interaction details. Apply the design document's explicit updates where the canvas predates a decision.

Paths are relative to the repository root, three levels above this file. Find **Front end**, **Screen coverage**, **Canvas updates this doc implies**, **API, events, search and integrations** and the relevant **Sequencing** row under `docs/design/` or in the Braid design document. Locate the canvas exports, source map, token sheet and fixtures in the checkout. State which references are unavailable and which comparisons that prevents. Do not invent measurements or claim an unseen artboard matches.

## Establish the implementation boundary

1. Map the artboard to its route or overlay using **Screen coverage**. Inspect adjacent routes and existing wrappers. Keep one route file per screen artboard. Reuse the shell and shared overlays.
2. Identify the generated API types, resource keys, subscriptions, commands, allowed actions and fixture data needed for this state. Start the screen when types exist. Use the fixture server generated from the same OpenAPI document until the endpoint exists. Reuse canvas seed data in Playwright.
3. Implement the smallest applicable layer. A missing primitive belongs in its wrapper, shared behavior belongs in a composite or the data layer, and screen composition belongs in the route. Check effects on every existing consumer before changing a wrapper.
4. Build the applicable loading, populated, empty, error, pending, disabled and recovery states alongside the primary view. Keep future milestone actions consistent with the screen coverage schedule.

## Stack and visual contract

- Ship the static Solid 2 bundle embedded in `braid`. Use `solid-js` 2, `@solidjs/web` 2, `@solidjs/router`, Vite 8 and `@solidjs/vite-plugin`. Exclude `@ui-sdk/core` from Vite dependency optimization.
- Pin the beta ui-sdk versions exactly. Wrap each control and overlay from `@ui-sdk/solid` and `@ui-sdk/core` once in its own file under `web/src/components/ui/`. Inspect installed types for the pinned API. Keep package-specific changes inside wrappers.
- Load `@ui-sdk/core/layer.css`, then `@ui-sdk/core/web.css`, then `web/src/styles/braid.css`. Preserve the canvas stylesheet unchanged. Resolve colors and other visual values through its tokens. Hex colors are confined to section 1 of that file.
- Target `data-slot` and state attributes such as `data-pending`. Keep state out of class names. Use the same light-dark token pairs for both themes.
- Self-host Atkinson Hyperlegible Next and Atkinson Hyperlegible Mono from the binary under the OFL. Match the artboard's font choices, sizes, weights and line heights. Wait for fonts before capturing screenshots.
- Add every wrapped primitive and composite in its supported states to the development-only gallery. Mirror the canvas design-system page. Exclude the gallery from production builds.

## Data flow and recovery

Use the generated TypeScript client through `web/src/data/`. Keep the browser on the public API and event stream. Regenerate stale types from the Rust contract. Avoid private route-local mock APIs.

| Situation | Required behavior |
| --- | --- |
| Route loads | Read a keyed cache via `createAsync`. Use Suspense fallbacks matching the loading artboard. Reuse cached resources on back navigation. |
| Live change | Use one SSE stream per tab at `/api/v1/events`. Subscribe and unsubscribe topics as routes mount and unmount. Patch the cache or invalidate and refetch the key. Avoid polling. |
| Connection recovers | Resume with `Last-Event-ID`. Refetch when the server reports an expired gap. Keep log and session offsets separate. Drive the offline banner from stream state. |
| Reversible edit | Optimistically update inexpensive actions such as labels, viewed state or thread resolution. Roll back on failure and show an error toast. |
| Ref or queue mutation | Show pending state until server confirmation. Never display a successful ref move or queue transition optimistically. |
| Draft | Save comment, review, issue and pull drafts to IndexedDB by subject while typing. Persist pending review comments on the server too. |
| Session expires | On 401, keep the page mounted and preserve drafts. Open the session-expired dialog, authenticate and retry the failed call. Preserve the original idempotency key for a retried write. |
| Route fails | Render 403 and 404 inside the shell. Restrict suggestions to visible repositories. Show the request ID in the route's 500 error boundary. |

## Commands and accessibility

Register each action once with ID, label, scope, shortcut and handler. Use the registry for `useShortcut`, button hints, the shortcuts dialog and command menu. Resolve multi-key sequences such as G then Q in the registry. Check scope transitions, text entry and conflicts with open overlays.

Compose the menu from ui-sdk `Command` inside `Dialog`. Implement commands, Ask via Tab and start-session pages as their milestones arrive. Preserve subject-specific availability and disabled reasons.

Every control must work by keyboard. Verify focus entry, trapping and restoration through ui-sdk overlays. Persist theme, density, diff view and reduced motion per device through ui-sdk Preferences. Exercise automated accessibility checks on every route and manually verify keyboard flows that automation cannot establish.

## Feature-specific rules

- **Review and queue.** Render the server's `mergeState` in one `features/pull/merge-box.tsx`. Use its primary action, secondary actions, allowed flags and reasons. Show matched rules and missing evidence for `blocked_evidence`. Follow the same server-owned action model for stack navigation, queue controls and session permissions.
- **Code and diffs.** Render structured server tokens and hunks. Use server line keys for anchors. Support unified and split layouts, virtualized file lists, on-demand hunks and explicit expansion for large files. Reuse the line renderer for blobs, blame and history.
- **Settings.** Render typed effective policy and schema. Build a local patch, request the server's TOML diff and save against the original version. Surface conflicts. Use server previews for queue shape and landing-rule history.
- **Content.** Render allow-listed Markdown nodes as Solid components. Keep raw HTML sinks out of the app. Preserve the strict CSP and use the designated content handler for downloads.

## Reconcile older artboards

Use “Auto-merge”, remove the Wiki toggle, and show Rust in the sample repository and language bar. Explain the path-lane tradeoff in lane settings. Name the connected app in the notification matrix.

Apply the landing-rule editor and presets, matched evidence, “Landed by rule”, “Landed, unread” with Mark read, Comment and Revert, review sessions and environment release rules at their scheduled milestones. The session example uses “push: allow” and “Merge: by rule only”. Mark any missing baseline as a design gap.

## Verify the screen

Run the available frontend lints, type checks and relevant Vitest tests. Exercise the user flow in Playwright with the shared fixture seed. Match the export's viewport, theme, density, fonts and state. Compare with the corresponding artboard using the project's tolerance. Inspect differences before changing a baseline. Check keyboard operation, focus restoration, accessibility, pending and failure recovery.

For M0, cover the gallery, shell, navigation and shortcuts, toasts, setup steps 1–2, sign-in and two-factor flow, error pages, list skeleton, offline banner and signed-out dialog as applicable to the assignment.

Report the artboard, route, states exercised, fixture or live endpoint, checks run, visual differences and missing evidence. Distinguish fixture success from live integration.
