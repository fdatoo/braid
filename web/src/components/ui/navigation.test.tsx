import { flush } from "solid-js";
import { expect, test } from "vitest";
import { renderInDom } from "../../test/render";
import { Collapsible } from "./collapsible";
import { Kbd } from "../kbd";
import { Link } from "./link";
import { Pagination } from "./pagination";
import { Tabs } from "./tabs";
import { Toolbar, ToolbarButton, ToolbarLink, ToolbarSeparator } from "./toolbar";
import { Tree } from "./tree";

test("Tabs links a selected tab to its panel and moves selection by keyboard", () => {
  const container = renderInDom(() => <Tabs label="Pull request" defaultValue="files" tabs={[
    { value: "conversation", label: "Conversation", panel: () => "Comments" },
    { value: "files", label: "Files", count: 4, panel: () => "Changed files" },
  ]} />);
  const list = container.querySelector('[data-slot="tabs-list"][role="tablist"]')!;
  const selected = list.querySelector<HTMLButtonElement>('[data-slot="tabs-tab"][data-selected]')!;
  const panel = document.getElementById(selected.getAttribute("aria-controls")!);
  expect(panel?.getAttribute("data-slot")).toBe("tabs-panel");
  expect(panel?.textContent).toBe("Changed files");
  expect(selected.querySelector(".b-count")?.textContent).toBe("4");
  selected.focus();
  selected.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowLeft", bubbles: true }));
  flush();
  expect(list.querySelector('[data-slot="tabs-tab"][data-selected]')?.textContent).toBe("Conversation");
});

test("Toolbar styles a pressed button and arrows move between its actions", () => {
  const container = renderInDom(() => (
    <Toolbar label="Formatting">
      <ToolbarButton label="Bold" pressed>B</ToolbarButton>
      <ToolbarSeparator />
      <ToolbarLink href="#help">Help</ToolbarLink>
    </Toolbar>
  ));
  const toolbar = container.querySelector('[data-slot="toolbar"][role="toolbar"]')!;
  const bold = toolbar.querySelector<HTMLButtonElement>('[data-slot="toolbar-button"][data-pressed]')!;
  const help = toolbar.querySelector('[data-slot="toolbar-link"]');
  expect(toolbar.querySelector('[data-slot="toolbar-separator"]')).not.toBeNull();
  expect(bold.getAttribute("aria-pressed")).toBe("true");
  expect(help?.getAttribute("href")).toBe("#help");
  bold.focus();
  bold.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
  flush();
  expect(document.activeElement).toBe(help);
});

test("Pagination renders links, the current page, a gap, and the disabled boundary", () => {
  const container = renderInDom(() => (
    <Pagination label="Commits pages" pageCount={41} page={1} getHref={(page) => `?page=${page}`} />
  ));
  const nav = container.querySelector('nav[data-slot="pagination"]')!;
  const current = nav.querySelector('a[data-slot="pagination-link"][data-current]');
  expect(current?.getAttribute("aria-current")).toBe("page");
  expect(current?.getAttribute("href")).toBe("?page=1");
  const previous = nav.querySelector('[data-slot="pagination-previous"][data-disabled]');
  expect(previous?.hasAttribute("href")).toBe(false);
  expect(nav.querySelector('a[data-slot="pagination-next"]')?.getAttribute("href")).toBe("?page=2");
  expect(nav.querySelector('[data-slot="pagination-ellipsis"]')?.textContent).toBe("…");
});

test("Tree preserves hierarchy and updates the indicator when opening and closing by keyboard", () => {
  const container = renderInDom(() => (
    <Tree label="Files" defaultValue="src/main.rs" items={[
      { value: "src", label: "src", children: [{ value: "src/main.rs", label: "main.rs" }] },
    ]} />
  ));
  const tree = container.querySelector('[data-slot="tree"][role="tree"]')!;
  const branch = tree.querySelector<HTMLElement>(':scope > [data-slot="tree-item"]')!;
  const indicator = branch.querySelector('[data-slot="tree-indicator"]')!;
  expect(branch.getAttribute("aria-expanded")).toBe("false");
  expect(indicator.hasAttribute("data-expanded")).toBe(false);
  branch.focus();
  branch.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
  flush();
  expect(branch.getAttribute("aria-expanded")).toBe("true");
  expect(indicator.hasAttribute("data-expanded")).toBe(true);
  const leaf = tree.querySelector<HTMLElement>(':scope > [data-slot="tree-item"][data-selected]')!;
  expect(leaf.getAttribute("aria-level")).toBe("2");
  expect(leaf.style.getPropertyValue("--tree-level")).toBe("2");
  expect(leaf.textContent).toBe("main.rs");

  branch.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowLeft", bubbles: true }));
  flush();
  expect(branch.getAttribute("aria-expanded")).toBe("false");
  expect(indicator.hasAttribute("data-expanded")).toBe(false);
  expect(tree.contains(leaf)).toBe(false);
  expect(document.activeElement).toBe(branch);
});

test("Collapsible uses its trigger and panel slots with an expanded state", () => {
  const container = renderInDom(() => <Collapsible label="Advanced">Branch patterns</Collapsible>);
  const disclosure = container.querySelector('[data-slot="collapsible"][data-closed]')!;
  const trigger = disclosure.querySelector<HTMLButtonElement>('[data-slot="collapsible-trigger"]')!;
  expect(trigger.getAttribute("aria-expanded")).toBe("false");
  trigger.click();
  flush();
  expect(disclosure.hasAttribute("data-open")).toBe(true);
  expect(trigger.getAttribute("aria-expanded")).toBe("true");
  expect(disclosure.querySelector('[data-slot="collapsible-panel"]')?.textContent).toBe("Branch patterns");
});

test("Link uses native navigation semantics", () => {
  const container = renderInDom(() => <Link href="/repos/braid">Open Braid</Link>);
  const link = container.querySelector('a[data-slot="link"]')!;
  expect(link.getAttribute("href")).toBe("/repos/braid");
});

test("Kbd keeps a native keyboard element and formats shortcut keys", () => {
  const container = renderInDom(() => <Kbd keys="mod+k" />);
  expect(container.querySelector("kbd")?.textContent).toMatch(/Ctrl\+K|⌘K/);
});
