import { flush } from "solid-js";
import { afterEach, beforeEach, expect, onTestFinished, test, vi } from "vitest";
import { renderInDom } from "../../test/render";
import { toast, ToastRegion } from "./toast";

beforeEach(() => {
  // jsdom has no layout or scroll engine. Supply geometry without replacing
  // focus, dismissal, or keyboard handling.
  const rect = new DOMRect(20, 20, 100, 30);
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockReturnValue(rect);
  vi.spyOn(Element.prototype, "getClientRects").mockImplementation(function (this: Element) {
    const boxes = this.isConnected && !this.closest("[hidden]") ? [rect] : [];
    return Object.assign(boxes, { item: (index: number) => boxes[index] ?? null });
  });
  Object.defineProperty(Element.prototype, "scrollIntoView", { configurable: true, value: vi.fn() });
  onTestFinished(() => {
    Reflect.deleteProperty(Element.prototype, "scrollIntoView");
  });
  vi.stubGlobal("ResizeObserver", class {
    observe() {}
    unobserve() {}
    disconnect() {}
  });
  toast.dismiss();
  flush();
});

afterEach(() => {
  toast.dismiss();
  flush();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

function slot(name: string) {
  return document.querySelector<HTMLElement>(`[data-slot="${name}"]`);
}

function slots(name: string) {
  return [...document.querySelectorAll<HTMLElement>(`[data-slot="${name}"]`)];
}

function press(key: string, target = document.activeElement!, options?: KeyboardEventInit) {
  const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...options });
  target.dispatchEvent(event);
  flush();
  return event;
}

function activate(button: HTMLElement) {
  button.focus();
  if (!press("Enter", button).defaultPrevented) {
    button.click();
    flush();
  }
}

function announcer(priority: "polite" | "assertive") {
  return [...document.querySelectorAll<HTMLElement>("[data-ui-sdk-announcer]")]
    .find((el) => (el.getAttribute("data-ui-sdk-announcer") ?? "") === (priority === "assertive" ? "assertive" : ""));
}

test("global toast renders every kind, newest first, with body only when given", async () => {
  renderInDom(() => <ToastRegion />);
  toast({ kind: "loading", title: "Starting Claude Code…", body: "Checking out BRD-425 on runner-2" });
  toast({ kind: "success", title: "#1284 added to the merge queue", body: "Position 3, batch 2" });
  toast({ kind: "default", title: "Copied braid co 1284" });
  toast({ kind: "warning", title: "Merged without the queue", body: "You bypassed required checks as an admin." });
  toast({ kind: "error", title: "Couldn't save settings", body: "main moved since you opened this page." });

  await vi.waitFor(() => expect(slots("toast")).toHaveLength(5));
  expect(slot("toast-region")?.getAttribute("data-side")).toBe("bottom");
  expect(slot("toast-region")?.getAttribute("data-align")).toBe("end");
  expect(slots("toast").map((el) => el.getAttribute("data-type"))).toEqual([
    "error", "warning", "default", "success", "loading",
  ]);
  expect(slots("toast-title").map((el) => el.textContent)).toEqual([
    "Couldn't save settings",
    "Merged without the queue",
    "Copied braid co 1284",
    "#1284 added to the merge queue",
    "Starting Claude Code…",
  ]);
  // The default toast has no body, so it renders no description.
  expect(slots("toast-description")).toHaveLength(4);
  expect(slots("toast")[2].querySelector('[data-slot="toast-description"]')).toBeNull();
  // Loading shows a spinner; the default kind shows the faint inbox icon.
  expect(slots("toast")[4].querySelector('[data-slot="spinner"]')).not.toBeNull();
  expect(slots("toast")[2].querySelector(".b-faint")).not.toBeNull();
});

test("only errors stay indefinitely by default; other toasts dismiss after five seconds", async () => {
  vi.useFakeTimers();
  renderInDom(() => <ToastRegion />);
  toast({ kind: "error", title: "Couldn't save settings" });
  toast({ kind: "success", title: "Saved" });

  await vi.advanceTimersByTimeAsync(0);
  flush();
  expect(slots("toast")).toHaveLength(2);

  await vi.advanceTimersByTimeAsync(4999);
  flush();
  expect(slots("toast")).toHaveLength(2);

  await vi.advanceTimersByTimeAsync(1);
  flush();
  expect(slots("toast")).toHaveLength(1);
  expect(slots("toast")[0].getAttribute("data-type")).toBe("error");
  expect(slots("toast-title")[0].textContent).toBe("Couldn't save settings");

  await vi.advanceTimersByTimeAsync(60000);
  flush();
  expect(slots("toast")).toHaveLength(1);

  toast.dismiss();
  await vi.advanceTimersByTimeAsync(0);
  flush();
  expect(slots("toast")).toHaveLength(0);
});

test("an explicit duration overrides the five second default", async () => {
  vi.useFakeTimers();
  renderInDom(() => <ToastRegion />);
  toast({ kind: "warning", title: "Merged without the queue", duration: 1000 });

  await vi.advanceTimersByTimeAsync(999);
  flush();
  expect(slot("toast")?.getAttribute("data-type")).toBe("warning");

  await vi.advanceTimersByTimeAsync(1);
  flush();
  expect(slot("toast")).toBeNull();
});

test("loading toasts dismiss after five seconds unless hovered", async () => {
  vi.useFakeTimers();
  renderInDom(() => <ToastRegion />);
  toast({ kind: "loading", title: "Starting Claude Code…", body: "Checking out BRD-425" });

  await vi.advanceTimersByTimeAsync(0);
  flush();
  expect(slot("toast")?.getAttribute("data-type")).toBe("loading");

  slot("toast-region")!.dispatchEvent(new MouseEvent("pointerenter"));
  await vi.advanceTimersByTimeAsync(10000);
  flush();
  expect(slot("toast")?.getAttribute("data-type")).toBe("loading");

  slot("toast-region")!.dispatchEvent(new MouseEvent("pointerleave"));
  await vi.advanceTimersByTimeAsync(4999);
  flush();
  expect(slot("toast")?.getAttribute("data-type")).toBe("loading");

  await vi.advanceTimersByTimeAsync(1);
  flush();
  expect(slot("toast")).toBeNull();
});

test("loading toasts can still be updated into another kind before they dismiss", async () => {
  vi.useFakeTimers();
  renderInDom(() => <ToastRegion />);
  const id = toast({ kind: "loading", title: "Starting Claude Code…", body: "Checking out BRD-425" });

  await vi.advanceTimersByTimeAsync(1000);
  flush();
  expect(slot("toast")?.getAttribute("data-type")).toBe("loading");

  expect(toast.update(id, { kind: "success", title: "#1273 merged", body: "Batch 1 landed on main" })).toBe(true);
  await vi.advanceTimersByTimeAsync(0);
  flush();
  expect(slot("toast")?.getAttribute("data-type")).toBe("success");
  expect(slot("toast-title")?.textContent).toBe("#1273 merged");
});

test("announces errors assertively and other kinds politely", async () => {
  renderInDom(() => <ToastRegion />);
  toast({ kind: "success", title: "Saved settings" });
  toast({ kind: "error", title: "Couldn't save settings", body: "main moved since you opened this page." });

  await vi.waitFor(() => {
    expect(announcer("polite")?.textContent).toContain("Saved settings");
    expect(announcer("assertive")?.textContent).toContain("Couldn't save settings");
  }, { timeout: 3000, interval: 50 });
});

test("global toast does not steal focus, F6 reaches it, and its action is keyboard reachable", async () => {
  const action = vi.fn();
  const view = renderInDom(() => (
    <>
      <button type="button" onClick={() => toast({
        kind: "success", title: "Added to the merge queue", body: "Position 3",
        action: { label: "Undo", onAction: action },
      })}>Queue pull request</button>
      <ToastRegion />
    </>
  ));
  const trigger = view.querySelector("button")!;
  activate(trigger);
  expect(document.activeElement).toBe(trigger);
  await vi.waitFor(() => expect(slot("toast")?.getAttribute("data-type")).toBe("success"));
  expect(document.activeElement).toBe(trigger);
  expect(slot("toast-action")?.textContent).toBe("Undo");

  press("F6");
  await vi.waitFor(() => expect(slot("toast")?.contains(document.activeElement)).toBe(true));

  const undo = slot("toast-action")!;
  undo.focus();
  expect(document.activeElement).toBe(undo);
  activate(undo);
  expect(action).toHaveBeenCalledTimes(1);
  await vi.waitFor(() => expect(slot("toast")).toBeNull());
});

test("Escape on a focused toast dismisses it and restores focus to the trigger", async () => {
  const view = renderInDom(() => (
    <>
      <button type="button" onClick={() => toast({ kind: "warning", title: "Merged without the queue" })}>Merge</button>
      <ToastRegion />
    </>
  ));
  const trigger = view.querySelector("button")!;
  activate(trigger);
  await vi.waitFor(() => expect(slot("toast")?.getAttribute("data-type")).toBe("warning"));

  press("F6");
  await vi.waitFor(() => expect(slot("toast")?.contains(document.activeElement)).toBe(true));
  press("Escape");
  await vi.waitFor(() => expect(slot("toast")).toBeNull());
  expect(document.activeElement).toBe(trigger);
});
