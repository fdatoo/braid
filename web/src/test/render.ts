import { render } from "@solidjs/web";
import type { JSX } from "@solidjs/web";
import { flush } from "solid-js";
import { onTestFinished } from "vitest";

export function renderInDom(view: () => JSX.Element) {
  const container = document.createElement("div");
  document.body.append(container);
  let dispose: (() => void) | undefined;
  onTestFinished(() => {
    try {
      dispose?.();
    } finally {
      container.remove();
    }
  });
  dispose = render(view, container);
  flush();
  return container;
}
