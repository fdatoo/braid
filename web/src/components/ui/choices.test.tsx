import { flush } from "solid-js";
import { expect, test } from "vitest";
import { renderInDom } from "../../test/render";
import { Checkbox } from "./checkbox";
import { RadioGroup } from "./radio";
import { SegmentedControl } from "./segmented-control";
import { Switch } from "./switch";
import { Toggle, ToggleGroup } from "./toggle";

test("Checkbox renders checked, unchecked, and mixed states and its indicator", () => {
  const container = renderInDom(() => (
    <>
      <Checkbox label="Viewed" defaultChecked />
      <Checkbox label="Not viewed" />
      <Checkbox label="Select all" defaultChecked="indeterminate" />
    </>
  ));
  const [checked, unchecked, mixed] = container.querySelectorAll<HTMLButtonElement>('button[data-slot="checkbox"]');
  expect(checked.hasAttribute("data-checked")).toBe(true);
  expect(unchecked.getAttribute("aria-checked")).toBe("false");
  expect(mixed.getAttribute("aria-checked")).toBe("mixed");
  expect(mixed.hasAttribute("data-indeterminate")).toBe(true);
  expect(mixed.querySelector('[data-slot="checkbox-indicator"]')).not.toBeNull();
  unchecked.click();
  flush();
  expect(unchecked.hasAttribute("data-checked")).toBe(true);
});

test("RadioGroup renders its disabled option and selects with arrow keys", () => {
  const container = renderInDom(() => (
    <RadioGroup label="Merge method" defaultValue="squash" options={[
      { value: "squash", label: "Squash", description: "One commit on main" },
      { value: "merge", label: "Merge commit", disabled: true },
      { value: "rebase", label: "Rebase" },
    ]} />
  ));
  const group = container.querySelector('[data-slot="radio-group"][role="radiogroup"]')!;
  expect(group.getAttribute("aria-label")).toBe("Merge method");
  const [squash, merge, rebase] = group.querySelectorAll<HTMLButtonElement>('[data-slot="radio"]');
  expect(squash.hasAttribute("data-checked")).toBe(true);
  expect(merge.hasAttribute("data-disabled")).toBe(true);
  squash.focus();
  squash.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
  flush();
  expect(document.activeElement).toBe(rebase);
  expect(rebase.hasAttribute("data-checked")).toBe(true);
});

test("Switch renders the thumb and does not change a disabled setting", () => {
  const container = renderInDom(() => (
    <Switch label="Retry a failed check once" defaultChecked disabled />
  ));
  const toggle = container.querySelector<HTMLButtonElement>('[data-slot="switch"][data-disabled]')!;
  expect(toggle.getAttribute("role")).toBe("switch");
  expect(toggle.querySelector('[data-slot="switch-thumb"]')).not.toBeNull();
  toggle.click();
  flush();
  expect(toggle.hasAttribute("data-checked")).toBe(true);
});

test("SegmentedControl reports the checked option in the canvas slot", () => {
  const container = renderInDom(() => (
    <SegmentedControl label="Diff view" defaultValue="unified" options={[
      { value: "unified", label: "Unified" }, { value: "split", label: "Split" },
    ]} />
  ));
  const segments = container.querySelector('[data-slot="segmented-control"][role="radiogroup"]')!;
  const [unified, split] = segments.querySelectorAll<HTMLButtonElement>('[data-slot="segmented-control-item"]');
  expect(unified.hasAttribute("data-checked")).toBe(true);
  split.click();
  flush();
  expect(split.getAttribute("aria-checked")).toBe("true");
  expect(split.hasAttribute("data-checked")).toBe(true);
  expect(unified.hasAttribute("data-checked")).toBe(false);
});

test("ToggleGroup maintains independent pressed states", () => {
  const container = renderInDom(() => (
    <ToggleGroup label="Show" defaultValue={["whitespace"]} multiple>
      <Toggle value="whitespace">Whitespace</Toggle>
      <Toggle value="blame">Blame</Toggle>
    </ToggleGroup>
  ));
  const group = container.querySelector('[data-slot="toggle-group"]')!;
  const [whitespace, blame] = group.querySelectorAll<HTMLButtonElement>('[data-slot="toggle"]');
  expect(whitespace.hasAttribute("data-pressed")).toBe(true);
  expect(blame.getAttribute("aria-pressed")).toBe("false");
  blame.click();
  flush();
  expect(blame.hasAttribute("data-pressed")).toBe(true);
  expect(whitespace.hasAttribute("data-pressed")).toBe(true);
});
