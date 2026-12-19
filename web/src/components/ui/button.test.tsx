import { flush } from "solid-js";
import { expect, test, vi } from "vitest";
import { renderInDom } from "../../test/render";
import { Button } from "./button";

test("renders the canvas variants and delegates hover and focus to the button", () => {
  const container = renderInDom(() => (
    <>
      <Button>Request changes</Button>
      <Button variant="outline-destructive" size="sm" disabled>Close pull request</Button>
      <Button variant="ghost" iconOnly label="More">⋯</Button>
    </>
  ));
  const [normal, disabled, icon] = container.querySelectorAll<HTMLButtonElement>('[data-slot="button"]');
  expect(normal.type).toBe("button");
  expect(normal.hasAttribute("data-variant")).toBe(false);
  expect(normal.hasAttribute("data-size")).toBe(false);
  normal.focus();
  expect(document.activeElement).toBe(normal);
  expect(disabled.getAttribute("data-variant")).toBe("outline-destructive");
  expect(disabled.getAttribute("data-size")).toBe("sm");
  expect(disabled.hasAttribute("data-disabled")).toBe(true);
  expect(disabled.disabled).toBe(true);
  expect(icon.hasAttribute("data-icon")).toBe(true);
  expect(icon.getAttribute("aria-label")).toBe("More");
});

test("a pending action keeps focus and ignores another press until it settles", async () => {
  const action = Promise.withResolvers<void>();
  const onClick = vi.fn(() => action.promise);
  const container = renderInDom(() => <Button variant="solid" onClick={onClick}>Merge</Button>);
  const button = container.querySelector("button")!;
  const spinner = button.querySelector<HTMLElement>('[data-slot="spinner"]')!;
  expect(spinner.style.visibility).toBe("hidden");
  expect(spinner.getAttribute("aria-hidden")).toBe("true");
  button.focus();
  button.click();
  flush();
  expect(button.hasAttribute("data-pending")).toBe(true);
  expect(button.getAttribute("aria-busy")).toBe("true");
  expect(spinner.style.visibility).not.toBe("hidden");
  expect(document.activeElement).toBe(button);
  button.click();
  expect(onClick).toHaveBeenCalledTimes(1);
  action.resolve();
  await action.promise;
  flush();
  expect(button.hasAttribute("data-pending")).toBe(false);
  expect(spinner.style.visibility).toBe("hidden");
});
