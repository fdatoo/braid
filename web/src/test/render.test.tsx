import { createSignal, flush } from "solid-js";
import { expect, test } from "vitest";
import { renderInDom } from "./render";

test("Vitest mounts reactive Solid JSX in the DOM", () => {
  const [count, setCount] = createSignal(0);
  const container = renderInDom(() => (
    <button onClick={() => setCount(count() + 1)}>{count()}</button>
  ));
  const button = container.querySelector("button")!;
  expect(button.textContent).toBe("0");
  button.click();
  flush();
  expect(button.textContent).toBe("1");
});
