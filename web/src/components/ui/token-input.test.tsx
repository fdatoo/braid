import { flush } from "solid-js";
import { expect, onTestFinished, test, vi } from "vitest";
import { renderInDom } from "../../test/render";
import { Field } from "./field";
import { TokenInput } from "./token-input";

test("[WA-11] TokenInput mounts text as text and exposes token state and removal", async () => {
  const writeHtml = vi.spyOn(Element.prototype, "innerHTML", "set");
  onTestFinished(() => writeHtml.mockRestore());
  const onValueChange = vi.fn();
  const container = renderInDom(() => (
    <Field label="Labels">
      <TokenInput
        placeholder="Add label"
        defaultValue={[
          { type: "label", value: "bisekt", label: "bisekt", status: "unresolved" },
          { type: "label", value: "merge-queue", label: "merge-queue", status: "pending" },
          "<b>literal text</b>",
        ]}
        onValueChange={onValueChange}
      />
    </Field>
  ));
  const root = container.querySelector('[data-slot="token-input"]')!;
  const editor = root.querySelector('[data-slot="token-input-editor"]')!;
  expect(editor.getAttribute("role")).toBe("textbox");
  expect(editor.getAttribute("aria-placeholder")).toBe("Add label");
  expect(editor.textContent).toContain("<b>literal text</b>");
  expect(editor.querySelector("b")).toBeNull();
  expect(writeHtml.mock.contexts).not.toContain(editor);
  const remove = await vi.waitFor(() => {
    expect(editor.querySelector('[data-slot="token-input-token"][data-pending]')?.textContent).toBe("merge-queue");
    const token = editor.querySelector('[data-slot="token-input-token"][data-unresolved]');
    expect(token?.textContent).toBe("bisekt");
    const control = token?.querySelector<HTMLElement>('[data-slot="token-input-token-remove"]');
    expect(control).not.toBeNull();
    return control!;
  });
  const range = document.createRange();
  range.selectNode(remove.closest('[data-slot="token-input-host"]')!);
  document.getSelection()!.addRange(range);
  document.dispatchEvent(new Event("selectionchange"));
  flush();
  expect(remove.closest('[data-slot="token-input-token"]')?.hasAttribute("data-selected")).toBe(true);

  remove.click();
  flush();
  expect(onValueChange.mock.calls[0]?.[0]).toEqual([
    expect.objectContaining({ value: "merge-queue" }), "<b>literal text</b>",
  ]);
  expect(editor.querySelector('[data-slot="token-input-token"][data-unresolved]')).toBeNull();
});
