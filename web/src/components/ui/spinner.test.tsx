import { expect, test } from "vitest";
import { renderInDom } from "../../test/render";
import { Spinner } from "./spinner";

test("Spinner renders the canvas slot without adding an unnamed status", () => {
  const container = renderInDom(() => <Spinner />);
  const spinner = container.querySelector('[data-slot="spinner"]');
  expect(spinner?.getAttribute("aria-hidden")).toBe("true");
});
