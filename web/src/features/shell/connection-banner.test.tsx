import { flush } from "solid-js";
import { expect, onTestFinished, test, vi } from "vitest";
import { createDataLayer, type EventStream } from "../../data";
import { renderInDom } from "../../test/render";
import { ConnectionBanner } from "./connection-banner";

test("connection banner follows the data layer and preserves child edits", async () => {
  const streams: EventStream<never>[] = [];
  const data = createDataLayer({
    accountId: "alice",
    transport: {
      open(stream) {
        streams.push(stream);
        return { setTopics() {} };
      },
    },
  });
  onTestFinished(data.dispose);
  const container = renderInDom(() => (
    <>
      <ConnectionBanner connectionState={data.connectionState} />
      <input aria-label="Edit" />
    </>
  ));
  const field = container.querySelector("input")!;
  field.value = "Unsent comment";

  expect(data.connectionState()).toBe("reconnecting");
  const banner = container.querySelector('[role="status"]');
  expect(banner?.classList.contains("flat")).toBe(true);
  expect(banner?.getAttribute("data-tone")).toBe("warning");
  expect(banner?.querySelector("strong")?.textContent).toBe("Reconnecting…");
  expect(banner?.textContent).toContain(
    "The live connection is not available. What you see may be out of date. Saved drafts are kept on this device.",
  );
  expect(banner?.textContent).not.toContain("Lost the live connection");
  expect(banner?.querySelector("svg path")?.getAttribute("d")).toBe(
    "M2 2l12 12M5 5.5A3.5 3.5 0 0 0 4.5 12.5H11M12.7 11.6A2.8 2.8 0 0 0 11.5 6.5 4 4 0 0 0 7 3.6",
  );

  streams[0].connected();
  flush();
  expect(data.connectionState()).toBe("connected");
  expect(container.querySelector('[role="status"]')).toBeNull();
  expect(container.querySelector("input")).toBe(field);
  expect(field.value).toBe("Unsent comment");

  streams[0].disconnected();
  flush();
  expect(data.connectionState()).toBe("reconnecting");
  expect(container.querySelector('[role="status"] strong')?.textContent).toBe("Reconnecting…");
  expect(container.querySelector("input")).toBe(field);
  expect(field.value).toBe("Unsent comment");

  await vi.waitFor(() => expect(streams).toHaveLength(2), { timeout: 2000 });
  streams[1].connected();
  flush();
  expect(container.querySelector('[role="status"]')).toBeNull();
  expect(container.querySelector("input")).toBe(field);
  expect(field.value).toBe("Unsent comment");
});

test("browser offline shows the offline banner and online reconnects without losing child edits", async () => {
  const online = vi.spyOn(navigator, "onLine", "get").mockReturnValue(true);
  const streams: EventStream<never>[] = [];
  const data = createDataLayer({
    accountId: "alice",
    transport: {
      open(stream) {
        streams.push(stream);
        return { setTopics() {} };
      },
    },
  });
  onTestFinished(() => {
    data.dispose();
    online.mockRestore();
  });
  const container = renderInDom(() => (
    <>
      <ConnectionBanner connectionState={data.connectionState} />
      <input aria-label="Edit" />
    </>
  ));
  const field = container.querySelector("input")!;
  field.value = "Unsent comment";

  streams[0].connected();
  flush();
  expect(data.connectionState()).toBe("connected");
  expect(container.querySelector('[role="status"]')).toBeNull();

  online.mockReturnValue(false);
  window.dispatchEvent(new Event("offline"));
  flush();
  expect(data.connectionState()).toBe("offline");
  const banner = container.querySelector('[role="status"]');
  expect(banner?.querySelector("strong")?.textContent).toBe("Offline");
  expect(banner?.textContent).toContain("Saved drafts are kept on this device.");
  expect(container.querySelector("input")).toBe(field);
  expect(field.value).toBe("Unsent comment");

  online.mockReturnValue(true);
  window.dispatchEvent(new Event("online"));
  flush();
  expect(data.connectionState()).toBe("reconnecting");
  expect(container.querySelector('[role="status"] strong')?.textContent).toBe("Reconnecting…");
  expect(container.querySelector("input")).toBe(field);
  expect(field.value).toBe("Unsent comment");

  await vi.waitFor(() => expect(streams).toHaveLength(2), { timeout: 2000 });
  streams[1].connected();
  flush();
  expect(container.querySelector('[role="status"]')).toBeNull();
  expect(container.querySelector("input")).toBe(field);
  expect(field.value).toBe("Unsent comment");
});

test("missing IndexedDB does not make the banner promise unsaved edits are recoverable", async () => {
  const streams: EventStream<never>[] = [];
  const data = createDataLayer({
    accountId: "alice",
    transport: {
      open(stream) {
        streams.push(stream);
        return { setTopics() {} };
      },
    },
    indexedDB: {
      open() {
        throw new Error("IndexedDB unavailable");
      },
    } as unknown as IDBFactory,
  });
  onTestFinished(data.dispose);
  const container = renderInDom(() => (
    <>
      <ConnectionBanner connectionState={data.connectionState} />
      <input aria-label="Edit" />
    </>
  ));
  const field = container.querySelector("input")!;
  field.value = "Unsent comment";

  await expect(
    data.drafts.subject<string>("comment", "repo-1", "issue-7").save("Unsent comment"),
  ).rejects.toThrow("IndexedDB unavailable");

  const banner = container.querySelector('[role="status"]');
  expect(banner?.textContent).toContain(
    "The live connection is not available. What you see may be out of date. Saved drafts are kept on this device.",
  );
  expect(banner?.textContent).not.toContain("Lost the live connection");
  expect(banner?.textContent).not.toContain("your drafts are saved");
  expect(banner?.textContent?.toLowerCase()).not.toContain("unsaved");
  expect(banner?.textContent?.toLowerCase()).not.toContain("recover");
});
