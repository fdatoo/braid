# Braid web app

This directory will hold the Solid app that uses Braid's public API.

## Component tests

Vitest uses jsdom and the existing Solid Vite plugin. In a `.test.tsx` file,
call `renderInDom(() => <Example />)` from `src/test/render.ts`. It attaches
the fixture to `document.body`, flushes the initial render, and disposes the
Solid root after the test. Call `flush()` from `solid-js` after firing an
event or setting a signal before checking the resulting DOM. Query
`document` for parts that render through a portal.

## Fixture development

Run `pnpm dev:fixtures` from `web` to serve the app and its fixture API on
`http://127.0.0.1:4173`. Set `BRAID_PREVIEW_PORT` for a separate worktree.
Use the same origin for visual captures, including the development gallery.
No Braid binary, database, credentials, or external services are needed.
Playwright starts this server by default, including for browser-only pages in
`e2e/fixtures/`. A second Vite server in the same workspace can replace the
first one's optimized dependency cache. `pnpm test:e2e` also runs the app,
foundations and `*.preview.spec.ts` tests against the production preview.

When an operation appears in `src/api/openapi.json`, add its `operationId`
to `operations` in `tools/fixtures/canvas.mjs`. A missing or removed
operation stops startup; a bad fixture response returns a diagnostic 500
and logs the operation. Restart after editing the document or fixture
scripts. Do not add fixture-only paths to the generated document.

- Use the canvas people, repositories and clock from `canvas.mjs`. Start
  with a private copy for mutable state. A handler can return a synchronous
  `commit` callback for an in-memory write; it runs only after validation.
  Restarting restores the seed. Security declarations do not trigger
  authorization or business rules.
- Handlers receive validated `path`, `query`, `header` and `body` values.
  Return `{ status, body?, headers?, commit? }` for JSON or an empty response.
  The server supplies the request ID. The validator supports local references,
  scalar path, query and header parameters, and JSON request bodies. New wire
  formats must gain validation rather than silently pass through.
- For an SSE response return `{ status, events }`, where each event has an
  increasing `id`, a delay `atMs` relative to connection open, and JSON `data`.
  The response schema checks the serialized SSE text before any frame is sent.
  A reconnect scenario can filter the script using a declared `Last-Event-ID`
  header. The connection stays open after the last frame.

The current generated API exposes only `GET /healthz`. The richer contract for
write and event tests lives in `tools/fixtures/fixtures.test.ts`, not in the
app or the running development server.
