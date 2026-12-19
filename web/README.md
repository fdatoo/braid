# Braid web app

This directory will hold the Solid app that uses Braid's public API.

## Component tests

Vitest uses jsdom and the existing Solid Vite plugin. In a `.test.tsx` file,
call `renderInDom(() => <Example />)` from `src/test/render.ts`. It attaches
the fixture to `document.body`, flushes the initial render, and disposes the
Solid root after the test. Call `flush()` from `solid-js` after firing an
event or setting a signal before checking the resulting DOM. Query
`document` for parts that render through a portal.
