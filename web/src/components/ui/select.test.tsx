import { flush } from "solid-js";
import { expect, test, vi } from "vitest";
import { renderInDom } from "../../test/render";
import { Field } from "./field";
import { Select } from "./select";

const options = [{ value: "main", label: "Main" }, { value: "stage", label: "Staging" }];

test("Select joins a Field, displays its placeholder, and opens an SDK listbox", async () => {
  const onValueChange = vi.fn();
  const container = renderInDom(() => (
    <Field label="Default branch" error="Choose a branch.">
      <Select options={options} placeholder="Choose…" onValueChange={onValueChange} />
    </Field>
  ));
  const trigger = container.querySelector<HTMLButtonElement>('button[data-slot="select-trigger"]')!;
  const value = trigger.querySelector('[data-slot="select-value"][data-placeholder]')!;
  expect(value.textContent).toBe("Choose…");
  expect(trigger.querySelector('[data-slot="select-arrow"]')).not.toBeNull();
  expect(trigger.getAttribute("aria-haspopup")).toBe("listbox");
  expect(trigger.getAttribute("aria-invalid")).toBe("true");
  expect(document.getElementById(trigger.getAttribute("aria-labelledby")!)?.textContent).toBe("Default branch");
  trigger.focus();
  trigger.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
  flush();
  const option = await vi.waitFor(() => {
    expect(trigger.getAttribute("aria-expanded")).toBe("true");
    const item = document.querySelector<HTMLElement>('[data-slot="select-content"] [data-slot="select-item"]');
    expect(item?.getAttribute("role")).toBe("option");
    return item!;
  });
  option.click();
  flush();
  expect(onValueChange.mock.calls[0]?.[0]).toBe("main");
  expect(value.textContent).toBe("Main");
  expect(value.hasAttribute("data-placeholder")).toBe(false);
});
