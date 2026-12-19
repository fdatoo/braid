# Frontend lint

Run `pnpm lint` from `web/`. It runs the regression fixtures, then reports violations in `src/`.

- The sink check rejects `innerHTML`, `outerHTML`, and `insertAdjacentHTML`, including constant computed member keys and JSX properties. It also checks `document.write`, `document.writeln`, calls to `Function`, and references to global `eval` even before a call.
- The part check recognizes ui-sdk imports and Braid wrappers, `data-slot` markup and selectors, and refs on those parts. It checks class props, statically visible object spreads, and class writes through `className`, `setAttribute("class", ...)`, or `classList` mutators. A local `const` alias of a class list is followed.
- The color check looks at CSS values and style inputs in JSX, including SVG presentation attributes and explicit DOM style writes in TSX. In those expressions it inspects local constants, call arguments, and integer lookups in array literals without spreads. It does not treat issue numbers, fragment links, or ordinary text as style inputs. Only the delimited token section of `src/styles/braid.css` is exempt.

These checks use syntax and local lexical bindings. They do not execute code, inspect called functions, trace values across files, or infer dynamically assembled keys, selectors, or styles. They are a source guardrail, not a substitute for safe rendering and CSP.
