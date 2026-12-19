import { createSignal, flush } from "solid-js";
import { expect, test, vi } from "vitest";
import { renderInDom } from "../test/render";
import { Avatar, AvatarStack } from "./avatar";
import { Badge, Pill } from "./badge";
import { Banner } from "./banner";
import { EmptyState } from "./empty-state";
import { Icon } from "./icon";
import { Kbd } from "./kbd";
import { ListGroup } from "./list-group";
import { ListRow } from "./list-row";
import { Skeleton } from "./skeleton";
import { StatusIcon } from "./status-icon";
import { Listbox } from "./ui/listbox";
import { Meter } from "./ui/meter";
import { Progress } from "./ui/progress";

test("Icon draws a decorative glyph or exposes an explicit label", () => {
  const view = renderInDom(() => <><Icon name="close" size="sm" /><Icon name="inbox" label="Inbox" /></>);
  const [decorative, named] = view.querySelectorAll("svg");
  expect([...decorative.classList]).toEqual(["b-i", "sm"]);
  expect(decorative.getAttribute("aria-hidden")).toBe("true");
  expect(named.getAttribute("aria-label")).toBe("Inbox");
  expect(named.querySelector("path")).not.toBeNull();
});

test("Avatar keeps a stable name and shows initials when a photo fails", () => {
  const view = renderInDom(() => (
    <AvatarStack>
      <Avatar name="Mira" initials="M" src="/mira.png" color={1} size="lg" />
      <Avatar name="Claude Code" initials="CC" agent />
    </AvatarStack>
  ));
  const [person, agent] = view.querySelectorAll('[data-slot="avatar"]');
  const photo = person.querySelector("img")!;
  expect(person.parentElement?.className).toBe("b-avstack");
  expect(person.getAttribute("aria-label")).toBe("Mira");
  expect(person.getAttribute("data-size")).toBe("lg");
  expect(person.getAttribute("style")).toContain("var(--b-p1)");
  photo.dispatchEvent(new Event("error"));
  flush();
  expect(person.querySelector('[data-slot="avatar-fallback"]')?.textContent).toBe("M");
  expect(agent.hasAttribute("data-agent")).toBe(true);
  expect(agent.textContent).toBe("CC");
});

test("Kbd renders a literal label without formatting it as a shortcut", () => {
  const view = renderInDom(() => <Kbd label="mod+k" />);
  expect(view.querySelector("kbd")?.textContent).toBe("mod+k");
});

test("StatusIcon uses different shapes for different states", () => {
  const view = renderInDom(() => <><StatusIcon status="passed" /><StatusIcon status="failed" label="Failed" /></>);
  const [passed, failed] = view.querySelectorAll("svg.b-st");
  expect(passed.getAttribute("viewBox")).toBe("0 0 14 14");
  expect(passed.querySelector("circle")?.getAttribute("fill")).toBe("var(--b-success)");
  expect(passed.querySelector("path")?.getAttribute("d")).not.toBe(failed.querySelector("path")?.getAttribute("d"));
  expect(failed.getAttribute("aria-label")).toBe("Failed");
});

test("Badge and Pill keep tone in attributes or token colors, not state classes", () => {
  const [tone, setTone] = createSignal<"success" | "danger">("success");
  const view = renderInDom(() => <><Badge tone={tone()}>Open</Badge><Pill tone="info">perf</Pill></>);
  const badge = view.querySelector(".b-badge")!;
  expect(badge.getAttribute("data-tone")).toBe("success");
  setTone("danger");
  flush();
  expect(badge.getAttribute("data-tone")).toBe("danger");
  expect(badge.className).toBe("b-badge");
  expect(view.querySelector(".b-pill .b-dot")?.getAttribute("style")).toContain("var(--b-info)");
});

test("Listbox moves the highlight between groups without changing selection", async () => {
  const view = renderInDom(() => (
    <Listbox label="Issues" multiple defaultValue={["BRD-412"]}>
      <ListGroup title="In review" count={1} icon={<StatusIcon status="in-review" />}>
        <ListRow value="BRD-412" idText="BRD-412" title="Batch compatible changes" />
      </ListGroup>
      <ListGroup title="In progress" count={1}>
        <ListRow value="BRD-421" idText="BRD-421" title="Restack pull requests" meta="12m" />
      </ListGroup>
    </Listbox>
  ));
  const list = view.querySelector<HTMLElement>('[role="listbox"]')!;
  const [first, second] = view.querySelectorAll('[role="option"]');
  const group = view.querySelector('[role="group"]')!;
  expect(list.getAttribute("aria-label")).toBe("Issues");
  await vi.waitFor(() => {
    expect(document.getElementById(group.getAttribute("aria-labelledby")!)?.textContent).toBe("In review1");
  });
  expect(first.querySelector(".b-id")?.textContent).toBe("BRD-412");
  expect(first.querySelector(".b-title")?.textContent).toBe("Batch compatible changes");
  expect(second.querySelector(".b-meta")?.textContent).toBe("12m");
  list.focus();
  flush();
  keydown(list, "ArrowDown");
  expect(first.hasAttribute("data-selected")).toBe(true);
  expect(second.hasAttribute("data-highlighted")).toBe(true);
  expect(second.hasAttribute("data-selected")).toBe(false);
  keydown(list, " ");
  expect(second.getAttribute("aria-selected")).toBe("true");
});

test("X toggles the highlighted multiselect row without replacing native keys or typeahead", () => {
  const [disabled, setDisabled] = createSignal(false);
  const view = renderInDom(() => (
    <Listbox label="Issues" multiple defaultValue={["alpha"]}>
      <ListRow value="alpha" title="Alpha" />
      <ListRow value="beta" title="Beta" disabled={disabled()} />
      <ListRow value="xray" title="X-ray" />
    </Listbox>
  ));
  const list = view.querySelector<HTMLElement>('[role="listbox"]')!;
  const [alpha, beta, xray] = list.querySelectorAll('[role="option"]');
  list.focus();
  flush();
  keydown(list, "ArrowDown");
  expect(list.getAttribute("aria-activedescendant")).toBe(beta.id);
  expect(list.getAttribute("aria-keyshortcuts")).toBe("X");

  expect(keydown(list, "x").defaultPrevented).toBe(true);
  expect(beta.getAttribute("aria-selected")).toBe("true");
  expect(alpha.getAttribute("aria-selected")).toBe("true");
  expect(list.getAttribute("aria-activedescendant")).toBe(beta.id);
  keydown(list, "x", { repeat: true });
  expect(beta.getAttribute("aria-selected")).toBe("true");
  keydown(list, "X", { shiftKey: true });
  expect(beta.getAttribute("aria-selected")).toBe("false");

  keydown(list, " ");
  expect(beta.getAttribute("aria-selected")).toBe("true");
  keydown(list, "Enter");
  expect(beta.getAttribute("aria-selected")).toBe("false");
  setDisabled(true);
  flush();
  keydown(list, "x");
  expect(beta.getAttribute("aria-selected")).toBe("false");
  expect(alpha.getAttribute("aria-selected")).toBe("true");
  keydown(list, "a");
  expect(list.getAttribute("aria-activedescendant")).toBe(alpha.id);
  expect(xray.getAttribute("aria-selected")).toBe("false");
});

test("X leaves unrelated fields, modified keys and single-select typeahead alone", () => {
  const change = vi.fn();
  const view = renderInDom(() => (
    <>
      <Listbox label="Issues" multiple onValueChange={change}>
        <ListRow value="alpha" title="Alpha" />
      </Listbox>
      <input aria-label="Filter" />
      <Listbox label="Sort">
        <ListRow value="alpha" title="Alpha" />
        <ListRow value="xray" title="X-ray" />
      </Listbox>
    </>
  ));
  const [multiple, single] = view.querySelectorAll<HTMLElement>('[role="listbox"]');
  const input = view.querySelector<HTMLInputElement>('input[aria-label="Filter"]')!;
  multiple.focus();
  flush();
  expect(keydown(multiple, "x", { ctrlKey: true }).defaultPrevented).toBe(false);
  expect(keydown(multiple, "x", { isComposing: true }).defaultPrevented).toBe(false);
  input.focus();
  expect(keydown(input, "x").defaultPrevented).toBe(false);
  expect(document.activeElement).toBe(input);
  expect(change).not.toHaveBeenCalled();

  single.focus();
  flush();
  keydown(single, "x");
  const xray = single.querySelectorAll('[role="option"]')[1];
  expect(single.getAttribute("aria-activedescendant")).toBe(xray.id);
  expect(xray.getAttribute("aria-selected")).toBe("false");
});

function keydown(target: HTMLElement, key: string, options?: KeyboardEventInit) {
  const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...options });
  target.dispatchEvent(event);
  flush();
  return event;
}

test("Banner distinguishes advisory status from urgent alerts", () => {
  const view = renderInDom(() => (
    <>
      <Banner tone="warning" title="Queue paused" layout="flat">Testing continues.</Banner>
      <Banner tone="danger" action={<a href="/run">Open run</a>}>Main is failing.</Banner>
    </>
  ));
  const status = view.querySelector('[role="status"]');
  expect(status?.classList.contains("flat")).toBe(true);
  expect(status?.getAttribute("data-tone")).toBe("warning");
  expect(status?.querySelector("strong")?.textContent).toBe("Queue paused");
  expect(view.querySelector('[role="alert"] a')?.textContent).toBe("Open run");
});

test("EmptyState renders the canvas illustration, heading and actions", () => {
  const view = renderInDom(() => (
    <EmptyState title="Inbox zero" icon={<Icon name="inbox" />} actions={<a href="/inbox/all">See everything</a>}>
      Reviews and mentions land here.
    </EmptyState>
  ));
  expect(view.querySelector(".b-empty h2")?.textContent).toBe("Inbox zero");
  expect(view.querySelector(".b-empty-art")?.getAttribute("aria-hidden")).toBe("true");
  expect(view.querySelector(".b-empty p")?.textContent).toBe("Reviews and mentions land here.");
  expect(view.querySelector(".b-empty .b-row a")?.getAttribute("href")).toBe("/inbox/all");
});

test("Skeleton only reserves visual space and is hidden from assistive technology", () => {
  const view = renderInDom(() => <Skeleton width="14px" height="14px" shape="circle" />);
  const skeleton = view.querySelector<HTMLElement>(".b-skel")!;
  expect(skeleton.style.width).toBe("14px");
  expect(skeleton.style.borderRadius).toBe("50%");
  expect(skeleton.getAttribute("aria-hidden")).toBe("true");
});

test("Progress renders a named range and switches to indeterminate without a stale value", () => {
  const [value, setValue] = createSignal<number | null>(1);
  const view = renderInDom(() => (
    <Progress label="Bisecting batch" value={value()} max={2} format={(value) => `${value} of 2`} />
  ));
  const bar = view.querySelector('[role="progressbar"]')!;
  expect(document.getElementById(bar.getAttribute("aria-labelledby")!)?.textContent).toBe("Bisecting batch");
  expect(bar.getAttribute("aria-valuenow")).toBe("1");
  expect(bar.querySelector('[data-slot="progress-value"]')?.textContent).toBe("1 of 2");
  setValue(null);
  flush();
  expect(bar.hasAttribute("data-indeterminate")).toBe(true);
  expect(bar.hasAttribute("aria-valuenow")).toBe(false);
});

test("Meter exposes the current reading and track", () => {
  const view = renderInDom(() => <Meter label="Session context" value={62} tone="warning" />);
  const bar = view.querySelector('[role="meter"]')!;
  expect(document.getElementById(bar.getAttribute("aria-labelledby")!)?.textContent).toBe("Session context");
  expect(bar.getAttribute("aria-valuenow")).toBe("62");
  expect(bar.querySelector('[data-slot="meter-value"]')?.textContent).toBe("62%");
  expect(bar.querySelector('[data-slot="meter-track"] [data-slot="meter-indicator"]')).not.toBeNull();
});
