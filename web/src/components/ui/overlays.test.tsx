import { flush } from "solid-js";
import { afterEach, beforeEach, expect, onTestFinished, test, vi } from "vitest";
import { renderInDom } from "../../test/render";
import { AlertDialog, confirm, ConfirmHost } from "./alert-dialog";
import { Combobox, ComboboxGroup, ComboboxGroupLabel, ComboboxItem } from "./combobox";
import { Command, CommandInput, CommandItem, CommandList, CommandStatus } from "./command";
import { Dialog, DialogClose, DialogContent, DialogTitle, DialogTrigger } from "./dialog";
import { Drawer, DrawerClose, DrawerContent, DrawerTitle, DrawerTrigger } from "./drawer";
import { Menu, MenuContent, MenuItem, MenuTrigger } from "./menu";
import { Popover, PopoverClose, PopoverContent, PopoverTitle, PopoverTrigger } from "./popover";
import { createToaster, ToastRegion } from "./toast";
import { Tooltip, TooltipContent, TooltipShortcut, TooltipTrigger } from "./tooltip";

beforeEach(() => {
  // jsdom has no layout or scroll engine. Supply geometry without replacing
  // focus, the overlay stack, dismissal, or keyboard handling.
  const rect = new DOMRect(20, 20, 100, 30);
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockReturnValue(rect);
  vi.spyOn(Element.prototype, "getClientRects").mockImplementation(function (this: Element) {
    const boxes = this.isConnected && !this.closest("[hidden]") ? [rect] : [];
    return Object.assign(boxes, { item: (index: number) => boxes[index] ?? null });
  });
  Object.defineProperty(Element.prototype, "scrollIntoView", { configurable: true, value: vi.fn() });
  // jsdom ships a hidden popover UA rule, but does not implement showPopover().
  const visibility = document.createElement("style");
  visibility.textContent = "[popover]:not([hidden]) { display: block; }";
  document.head.append(visibility);
  onTestFinished(() => {
    visibility.remove();
    Reflect.deleteProperty(Element.prototype, "scrollIntoView");
  });
  vi.stubGlobal("ResizeObserver", class {
    observe() {}
    unobserve() {}
    disconnect() {}
  });
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function slot(name: string) {
  return document.querySelector<HTMLElement>(`[data-slot="${name}"]`);
}

function press(key: string, target = document.activeElement!, options?: KeyboardEventInit) {
  const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...options });
  target.dispatchEvent(event);
  flush();
  return event;
}

// jsdom doesn't synthesize a button click from Enter. Only supply the browser
// default when ui-sdk did not handle the key itself.
function activate(button: HTMLElement) {
  button.focus();
  if (!press("Enter", button).defaultPrevented) {
    button.click();
    flush();
  }
}

async function escapeCloses(popup: string, trigger: HTMLElement) {
  press("Escape");
  await vi.waitFor(() => expect(slot(popup)).toBeNull());
  expect(document.activeElement).toBe(trigger);
}

test("Menu opens with ArrowDown, highlights actions, and restores the trigger on Escape", async () => {
  const rename = vi.fn();
  renderInDom(() => (
    <Menu>
      <MenuTrigger>Actions</MenuTrigger>
      <MenuContent>
        <MenuItem value="rename" onSelect={rename}>Rename</MenuItem>
        <MenuItem value="close" destructive>Close pull request</MenuItem>
      </MenuContent>
    </Menu>
  ));
  const trigger = slot("menu-trigger")!;
  trigger.focus();
  press("ArrowDown", trigger);
  const menu = slot("menu-content")!;
  expect(menu.getAttribute("role")).toBe("menu");
  await vi.waitFor(() => expect(document.activeElement?.textContent).toBe("Rename"));
  press("ArrowDown");
  expect(document.activeElement?.hasAttribute("data-destructive")).toBe(true);
  await escapeCloses("menu-content", trigger);
  expect(rename).not.toHaveBeenCalled();
});

test("Popover moves focus into a nonmodal named panel and returns it on Escape", async () => {
  renderInDom(() => (
    <Popover>
      <PopoverTrigger>Display</PopoverTrigger>
      <PopoverContent>
        <PopoverTitle>Display options</PopoverTitle>
        <PopoverClose>Done</PopoverClose>
      </PopoverContent>
    </Popover>
  ));
  const trigger = slot("popover-trigger")!;
  activate(trigger);
  const panel = slot("popover-content")!;
  expect(panel.getAttribute("role")).toBe("dialog");
  expect(panel.getAttribute("aria-modal")).not.toBe("true");
  expect(document.getElementById(panel.getAttribute("aria-labelledby")!)?.textContent).toBe("Display options");
  await vi.waitFor(() => expect(document.activeElement).toBe(slot("popover-close")));
  await escapeCloses("popover-content", trigger);
});

test("Dialog moves focus inside, wraps Tab, and returns focus on Escape", async () => {
  renderInDom(() => (
    <Dialog>
      <DialogTrigger>New issue</DialogTrigger>
      <DialogContent>
        <DialogTitle>New issue</DialogTitle>
        <input aria-label="Issue title" />
        <DialogClose>Close</DialogClose>
      </DialogContent>
    </Dialog>
  ));
  const trigger = slot("dialog-trigger")!;
  activate(trigger);
  const panel = slot("dialog-content")!;
  const input = panel.querySelector("input")!;
  expect(panel.getAttribute("aria-modal")).toBe("true");
  expect(slot("dialog-backdrop")).not.toBeNull();
  await vi.waitFor(() => expect(document.activeElement).toBe(input));
  slot("dialog-close")!.focus();
  press("Tab");
  expect(document.activeElement).toBe(input);
  await escapeCloses("dialog-content", trigger);
});


test("AlertDialog focuses Cancel and Escape never confirms", async () => {
  const stop = vi.fn();
  renderInDom(() => (
    <AlertDialog trigger="Stop" title="Stop this session?"
      description="Unpushed work will be lost." confirmLabel="Stop session" onConfirm={stop}
    />
  ));
  const trigger = slot("alert-dialog-trigger")!;
  activate(trigger);
  const dialog = slot("alert-dialog-content")!;
  expect(dialog.getAttribute("role")).toBe("alertdialog");
  expect(slot("alert-dialog-description")?.textContent).toBe("Unpushed work will be lost.");
  await vi.waitFor(() => expect(document.activeElement?.textContent).toBe("Cancel"));
  await escapeCloses("alert-dialog-content", trigger);
  expect(stop).not.toHaveBeenCalled();
  activate(trigger);
  activate(document.querySelector<HTMLElement>('[data-slot="alert-dialog-close"][data-variant="destructive"]')!);
  await vi.waitFor(() => expect(slot("alert-dialog-content")).toBeNull());
  expect(stop).toHaveBeenCalledTimes(1);
});

test("confirm resolves false on Escape and true only for the accepting action", async () => {
  const answer = vi.fn();
  const view = renderInDom(() => (
    <>
      <button type="button" onClick={() => void confirm({ title: "Delete repository?", confirmLabel: "Delete" }).then(answer)}>
        Delete repository
      </button>
      <ConfirmHost />
    </>
  ));
  const trigger = view.querySelector("button")!;
  activate(trigger);
  await vi.waitFor(() => expect(document.activeElement?.textContent).toBe("Cancel"));
  await escapeCloses("alert-dialog-content", trigger);
  await vi.waitFor(() => expect(answer).toHaveBeenNthCalledWith(1, false));
  activate(trigger);
  await vi.waitFor(() => expect(slot("alert-dialog-title")?.textContent).toBe("Delete repository?"));
  activate(document.querySelector<HTMLElement>('[data-slot="alert-dialog-close"][data-variant="destructive"]')!);
  await vi.waitFor(() => expect(answer).toHaveBeenNthCalledWith(2, true));
});

test("Drawer opens on the right, moves focus inside, and restores the trigger on Escape", async () => {
  renderInDom(() => (
    <Drawer>
      <DrawerTrigger>Batch details</DrawerTrigger>
      <DrawerContent>
        <DrawerTitle>Batch 2</DrawerTitle>
        <DrawerClose>Close</DrawerClose>
      </DrawerContent>
    </Drawer>
  ));
  const trigger = slot("drawer-trigger")!;
  activate(trigger);
  expect(slot("drawer-content")?.getAttribute("data-side")).toBe("right");
  expect(slot("drawer-backdrop")).not.toBeNull();
  await vi.waitFor(() => expect(document.activeElement).toBe(slot("drawer-close")));
  await escapeCloses("drawer-content", trigger);
});

test("Command in a Dialog focuses its input and Escape leaves commands unrun", async () => {
  const run = vi.fn();
  renderInDom(() => (
    <Dialog>
      <DialogTrigger>Commands</DialogTrigger>
      <DialogContent initialFocus='[data-slot="command-input"]'>
        <DialogTitle>Commands</DialogTitle>
        <Command onAction={run}>
          <CommandInput aria-label="Search commands" />
          <CommandList>
            <CommandItem value="merge" disabled>Auto-merge</CommandItem>
            <CommandItem value="copy">Copy checkout command</CommandItem>
          </CommandList>
          <CommandStatus>Enter to run</CommandStatus>
        </Command>
      </DialogContent>
    </Dialog>
  ));
  const trigger = slot("dialog-trigger")!;
  activate(trigger);
  expect(slot("command-list")?.getAttribute("role")).toBe("listbox");
  expect(slot("command-status")?.textContent).toBe("Enter to run");
  expect(slot("command-item")?.hasAttribute("data-disabled")).toBe(true);
  await vi.waitFor(() => expect(document.activeElement).toBe(slot("command-input")));
  await escapeCloses("dialog-content", trigger);
  expect(run).not.toHaveBeenCalled();
});

test("Combobox puts the search in the popup and restores the trigger on Escape", async () => {
  const change = vi.fn();
  renderInDom(() => (
    <Combobox label="Assign to" onValueChange={change}>
      <ComboboxGroup>
        <ComboboxGroupLabel>People</ComboboxGroupLabel>
        <ComboboxItem value="lea" label="Lea" />
        <ComboboxItem value="mira" label="Mira" />
      </ComboboxGroup>
    </Combobox>
  ));
  const trigger = slot("combobox-trigger")!;
  activate(trigger);
  const input = slot("combobox-input")!;
  expect(slot("combobox-content")?.contains(input)).toBe(true);
  expect(trigger.querySelector(':scope > svg[data-slot="combobox-arrow"]')).not.toBeNull();
  expect(slot("combobox-group-label")?.textContent).toBe("People");
  await vi.waitFor(() => expect(document.activeElement).toBe(input));
  press("ArrowDown");
  expect(input.hasAttribute("aria-activedescendant")).toBe(true);
  await escapeCloses("combobox-content", trigger);
  expect(change).not.toHaveBeenCalled();
  activate(trigger);
  await vi.waitFor(() => expect(document.activeElement).toBe(slot("combobox-input")));
  press("ArrowDown");
  press("Enter");
  await vi.waitFor(() => expect(slot("combobox-content")).toBeNull());
  expect(change.mock.calls[0]?.[0]).toBe("lea");
  expect(document.activeElement).toBe(trigger);
});

test("Tooltip opens on keyboard focus and Escape hides it without moving focus", async () => {
  renderInDom(() => (
    <Tooltip>
      <TooltipTrigger aria-label="Copy">Copy</TooltipTrigger>
      <TooltipContent>Copy SHA <TooltipShortcut shortcut="c" /></TooltipContent>
    </Tooltip>
  ));
  const trigger = slot("tooltip-trigger")!;
  trigger.focus();
  flush();
  await vi.waitFor(() => expect(slot("tooltip-content")?.hasAttribute("data-open")).toBe(true));
  expect(slot("tooltip-content")?.getAttribute("role")).toBe("tooltip");
  expect(slot("tooltip-content")?.querySelector("kbd")?.textContent).toContain("C");
  press("Escape");
  await vi.waitFor(() => expect(slot("tooltip-content")?.hasAttribute("hidden")).toBe(true));
  expect(document.activeElement).toBe(trigger);
});

test("Toast does not steal focus but F6 reaches it, then Escape restores focus", async () => {
  const toaster = createToaster();
  const action = vi.fn();
  const view = renderInDom(() => (
    <>
      <button type="button" onClick={() => toaster.success("Added to the merge queue", {
        description: "Position 3", duration: Infinity, action: { label: "Undo", onAction: action },
      })}>Queue pull request</button>
      <ToastRegion toaster={toaster} />
    </>
  ));
  const trigger = view.querySelector("button")!;
  activate(trigger);
  expect(document.activeElement).toBe(trigger);
  await vi.waitFor(() => expect(slot("toast")?.getAttribute("data-type")).toBe("success"));
  expect(slot("toast-region")?.getAttribute("data-side")).toBe("bottom");
  expect(slot("toast-region")?.getAttribute("data-align")).toBe("end");
  expect(slot("toast-title")?.textContent).toBe("Added to the merge queue");
  expect(slot("toast-action")?.textContent).toBe("Undo");
  press("F6");
  await vi.waitFor(() => expect(slot("toast")?.contains(document.activeElement)).toBe(true));
  await escapeCloses("toast", trigger);
  expect(action).not.toHaveBeenCalled();
});
