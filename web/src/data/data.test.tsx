import { createSignal, Errored, flush, Loading, onCleanup, Show } from "solid-js";
import { expect, onTestFinished, test, vi } from "vitest";
import { renderInDom } from "../test/render";
import { apiData, ApiFailure, createBrowserEventTransport, createDataLayer, createPendingMutation, defineResource, type EventStream } from ".";

const health = defineResource(async (api, _key: readonly [], signal) => apiData(await api.GET("/healthz", { signal })));
const url = location.origin;

function layer(fetch: (request: Request) => Promise<Response>) {
  const data = createDataLayer({ accountId: "alice", baseUrl: url, fetch });
  onTestFinished(data.dispose);
  return data;
}

function healthView(data: ReturnType<typeof layer>) {
  const value = data.useResource(health, (): [] => []);
  return <output>{value().ok ? "Healthy" : "Unhealthy"}</output>;
}

test("a keyed async read suspends once, deduplicates concurrent reads, and restores on back navigation", async () => {
  const response = Promise.withResolvers<Response>();
  const fetch = vi.fn(async () => Response.json({ ok: false }))
    .mockImplementationOnce(async () => response.promise);
  const data = layer(fetch);
  const [show, setShow] = createSignal(true);
  const container = renderInDom(() => (
    <Show when={show()}>
      <Loading fallback="Loading">
        {healthView(data)}{healthView(data)}
      </Loading>
    </Show>
  ));
  expect(container.textContent).toBe("Loading");
  response.resolve(Response.json({ ok: true }));
  await vi.waitFor(() => expect(container.textContent).toBe("HealthyHealthy"));
  expect(fetch).toHaveBeenCalledOnce();
  setShow(false);
  flush();
  setShow(true);
  flush();
  expect(container.textContent).toBe("HealthyHealthy");
  expect(fetch).toHaveBeenCalledOnce();
  await vi.waitFor(() => expect(container.textContent).toBe("UnhealthyUnhealthy"));
  expect(fetch).toHaveBeenCalledTimes(2);
});

test("changing route parameters does not merge distinct resource keys", async () => {
  const read = vi.fn(async (_api, [key]: readonly [string]) => key.toUpperCase());
  const resource = defineResource(read);
  const data = layer(vi.fn());
  const [key, setKey] = createSignal("first");
  function View() {
    const value = data.useResource(resource, (): [string] => [key()]);
    return <output>{value()}</output>;
  }
  const container = renderInDom(() => <Loading fallback="Loading"><View /></Loading>);
  await vi.waitFor(() => expect(container.textContent).toBe("FIRST"));
  setKey("second");
  flush();
  await vi.waitFor(() => expect(container.textContent).toBe("SECOND"));
  setKey("first");
  flush();
  expect(container.textContent).toBe("FIRST");
  expect(read.mock.calls.map(([, parts]) => parts)).toEqual([["first"], ["second"]]);
});

test("an invalidation and a patch both supersede older replies, even if abort is ignored", async () => {
  const updates = [Promise.withResolvers<number>(), Promise.withResolvers<number>(), Promise.withResolvers<number>()];
  const read = vi.fn<() => Promise<number>>()
    .mockResolvedValueOnce(0)
    .mockImplementationOnce(() => updates[0].promise)
    .mockImplementationOnce(() => updates[1].promise)
    .mockImplementationOnce(() => updates[2].promise);
  const resource = defineResource(read);
  const data = layer(vi.fn());
  function View() {
    const value = data.useResource(resource, () => []);
    return <output>{value()}</output>;
  }
  const container = renderInDom(() => <Loading fallback="Loading"><View /></Loading>);
  await vi.waitFor(() => expect(container.textContent).toBe("0"));
  data.invalidate(resource, []);
  await vi.waitFor(() => expect(read).toHaveBeenCalledTimes(2));
  data.invalidate(resource, []);
  await vi.waitFor(() => expect(read).toHaveBeenCalledTimes(3));
  updates[0].resolve(-1);
  await updates[0].promise;
  flush();
  expect(container.textContent).toBe("0");

  data.patch(resource, [], () => 2);
  await vi.waitFor(() => expect(read).toHaveBeenCalledTimes(4));
  updates[1].resolve(-2);
  await updates[1].promise;
  flush();
  expect(container.textContent).toBe("2");
  updates[2].resolve(3);
  await vi.waitFor(() => expect(container.textContent).toBe("3"));
});

test("a 401 preserves mounted route state, then retries with the verified account", async () => {
  const fetch = vi.fn(async () => Response.json({ ok: false }))
    .mockImplementationOnce(async () => Response.json({ ok: true }))
    .mockImplementationOnce(async () => new Response(null, { status: 401 }));
  const data = layer(fetch);
  const container = renderInDom(() => (
    <>
      <output>{data.sessionExpired() ? "Sign-in needed" : "Signed in"}</output>
      <Loading fallback="Loading">{healthView(data)}<input /></Loading>
    </>
  ));
  await vi.waitFor(() => expect(container.textContent).toContain("Healthy"));
  const field = container.querySelector("input")!;
  field.value = "Unsent comment";
  data.invalidate(health, []);
  await vi.waitFor(() => expect(container.textContent).toContain("Sign-in neededHealthy"));
  expect(fetch).toHaveBeenCalledTimes(2);
  data.resumeSession("alice");
  await vi.waitFor(() => expect(container.textContent).toContain("Signed inUnhealthy"));
  expect(container.querySelector("input")).toBe(field);
  expect(field.value).toBe("Unsent comment");
  expect(fetch).toHaveBeenCalledTimes(3);
});

test("an account change revokes already loaded readers even with an in-flight refresh", async () => {
  const response = Promise.withResolvers<Response>();
  const fetch = vi.fn(async () => response.promise)
    .mockImplementationOnce(async () => Response.json({ ok: true }));
  const data = layer(fetch);
  const container = renderInDom(() => (
    <Errored fallback="Revoked">
      <Loading fallback="Loading">{healthView(data)}</Loading>
    </Errored>
  ));
  await vi.waitFor(() => expect(container.textContent).toBe("Healthy"));
  data.invalidate(health, []);
  await vi.waitFor(() => expect(fetch).toHaveBeenCalledTimes(2));
  expect(data.resumeSession("bob")).toBe(false);
  response.resolve(Response.json({ ok: false }));
  await vi.waitFor(() => expect(container.textContent).toBe("Revoked"));
});

test("a terminal read 401 stays behind Loading and a later explicit sign-in can recover it", async () => {
  const fetch = vi.fn(async () => Response.json({ ok: true }))
    .mockImplementationOnce(async () => new Response(null, { status: 401 }))
    .mockImplementationOnce(async () => new Response(null, { status: 401 }));
  const data = layer(fetch);
  const container = renderInDom(() => (
    <>
      <output>{data.sessionExpired() ? "Sign-in needed" : "Signed in"}</output>
      <Loading fallback="Loading">{healthView(data)}</Loading>
    </>
  ));
  await vi.waitFor(() => expect(container.textContent).toBe("Sign-in neededLoading"));
  data.resumeSession("alice");
  await vi.waitFor(() => {
    expect(fetch).toHaveBeenCalledTimes(2);
    expect(container.textContent).toBe("Sign-in neededLoading");
  });
  data.resumeSession("alice");
  await vi.waitFor(() => expect(container.textContent).toBe("Signed inHealthy"));
  expect(fetch).toHaveBeenCalledTimes(3);
});

test.each([403, 404, 500])("a %i error reaches the route boundary with its request ID", async (status) => {
  const data = layer(async () => Response.json({ message: "Fixture error" }, {
    status, headers: { "X-Request-Id": "fixture-id" },
  }));
  const container = renderInDom(() => (
    <Errored fallback={(error) => {
      const failure = error();
      return failure instanceof ApiFailure ? `${failure.status} ${failure.requestId}` : "Wrong error";
    }}>
      <Loading fallback="Loading">{healthView(data)}</Loading>
    </Errored>
  ));
  await vi.waitFor(() => expect(container.textContent).toBe(`${status} fixture-id`));
});

test("a rollback removes only its overlay, preserving concurrent edits and event patches", async () => {
  const error = new Error("Rejected");
  const report = vi.fn();
  const data = createDataLayer({ accountId: "alice", reportEditFailure: report });
  onTestFinished(data.dispose);
  const confirmed = Promise.withResolvers<{ label: string; title: string; resolved: boolean }>();
  const read = vi.fn(async () => confirmed.promise)
    .mockResolvedValueOnce({ label: "open", title: "Original", resolved: false });
  const resource = defineResource(read);
  function View() {
    const value = data.useResource(resource, () => []);
    return <output>{value().label} {value().title} {String(value().resolved)}</output>;
  }
  const container = renderInDom(() => <Loading fallback="Loading"><View /></Loading>);
  await vi.waitFor(() => expect(container.textContent).toBe("open Original false"));
  const first = Promise.withResolvers<void>();
  const second = Promise.withResolvers<void>();
  const rollback = expect(data.optimistic(resource, [], (row) => ({ ...row, label: "queued" }), () => first.promise))
    .rejects.toBe(error);
  const edit = data.optimistic(resource, [], (row) => ({ ...row, resolved: true }), () => second.promise);
  data.patch(resource, [], (row) => ({ ...row, title: "Live" }));
  flush();
  expect(container.textContent).toBe("queued Live true");
  first.reject(error);
  await rollback;
  flush();
  expect(container.textContent).toBe("open Live true");
  expect(report).toHaveBeenCalledExactlyOnceWith(error);
  second.resolve();
  await edit;
  flush();
  expect(container.textContent).toBe("open Live true");
  confirmed.resolve({ label: "open", title: "Confirmed by server", resolved: true });
  await vi.waitFor(() => expect(container.textContent).toBe("open Confirmed by server true"));
});

test("a failed refresh preserves a loaded snapshot and outstanding overlays until the second write completes", async () => {
  const data = createDataLayer({ accountId: "alice" });
  onTestFinished(data.dispose);
  type Row = { label: string; title: string; resolved: boolean };
  const refresh = Promise.withResolvers<Row>();
  const read = vi.fn<() => Promise<Row>>()
    .mockResolvedValueOnce({ label: "open", title: "Original", resolved: false })
    .mockImplementationOnce(() => refresh.promise)
    .mockResolvedValueOnce({ label: "queued", title: "Confirmed by server", resolved: true });
  const resource = defineResource(read);
  function View() {
    const value = data.useResource(resource, () => []);
    return <output>{value().label} {value().title} {String(value().resolved)}</output>;
  }
  const container = renderInDom(() => (
    <Errored fallback="Error">
      <Loading fallback="Loading"><View /></Loading>
    </Errored>
  ));
  await vi.waitFor(() => expect(container.textContent).toBe("open Original false"));
  const firstSend = Promise.withResolvers<void>();
  const secondSend = Promise.withResolvers<void>();
  const first = data.optimistic(resource, [], (row) => ({ ...row, label: "queued" }), () => firstSend.promise);
  const second = data.optimistic(resource, [], (row) => ({ ...row, resolved: true }), () => secondSend.promise);
  flush();
  expect(container.textContent).toBe("queued Original true");
  firstSend.resolve();
  await first;
  await vi.waitFor(() => expect(read).toHaveBeenCalledTimes(2));
  const handled = refresh.promise.catch(() => {});
  refresh.reject(new Error("Refresh failed"));
  await handled;
  flush();
  expect(container.textContent).toBe("queued Original true");
  secondSend.resolve();
  await second;
  await vi.waitFor(() => expect(container.textContent).toBe("queued Confirmed by server true"));
  expect(read).toHaveBeenCalledTimes(3);
});

test.each([403, 404])("a %i refresh after loading renders the error instead of the stale value or overlays", async (status) => {
  const data = createDataLayer({ accountId: "alice" });
  onTestFinished(data.dispose);
  type Row = { label: string; title: string; resolved: boolean };
  const refresh = Promise.withResolvers<Row>();
  const read = vi.fn<() => Promise<Row>>()
    .mockResolvedValueOnce({ label: "open", title: "Original", resolved: false })
    .mockImplementationOnce(() => refresh.promise);
  const resource = defineResource(read);
  function View() {
    const value = data.useResource(resource, () => []);
    return <output>{value().label} {value().title} {String(value().resolved)}</output>;
  }
  const container = renderInDom(() => (
    <Errored fallback={(error) => {
      const failure = error();
      return failure instanceof ApiFailure ? `${failure.status} ${failure.requestId}` : "Wrong error";
    }}>
      <Loading fallback="Loading"><View /></Loading>
    </Errored>
  ));
  await vi.waitFor(() => expect(container.textContent).toBe("open Original false"));
  const send = Promise.withResolvers<void>();
  const edit = data.optimistic(resource, [], (row) => ({ ...row, label: "queued" }), () => send.promise);
  flush();
  expect(container.textContent).toBe("queued Original false");
  data.invalidate(resource, []);
  await vi.waitFor(() => expect(read).toHaveBeenCalledTimes(2));
  const handled = refresh.promise.catch(() => {});
  refresh.reject(new ApiFailure({
    response: new Response(null, { status, headers: { "X-Request-Id": "fixture-id" } }),
  }));
  await handled;
  flush();
  expect(container.textContent).toBe(`${status} fixture-id`);
  send.resolve();
  await edit;
});

test("pending mutations report concurrent work without taking a cache update", async () => {
  const work = Promise.withResolvers<string>();
  const pending = createPendingMutation((send: () => Promise<string>) => send());
  expect(pending.pending()).toBe(false);
  const sent = pending.run(() => work.promise);
  const failed = pending.run(async () => { throw new Error("Conflict"); });
  flush();
  expect(pending.pending()).toBe(true);
  await expect(failed).rejects.toThrow("Conflict");
  flush();
  expect(pending.pending()).toBe(true);
  work.resolve("Server confirmation");
  await expect(sent).resolves.toBe("Server confirmation");
  flush();
  expect(pending.pending()).toBe(false);
});

test("scoped topic registration shares the tab connection and resumes only the live topic set", async () => {
  const streams: EventStream<number>[] = [];
  const setTopics = vi.fn();
  const data = createDataLayer({
    accountId: "alice",
    transport: {
      open(stream: EventStream<number>) {
        streams.push(stream);
        return { setTopics };
      },
    },
  });
  onTestFinished(data.dispose);
  const receive = vi.fn();
  const [left, setLeft] = createSignal(true);
  const [right, setRight] = createSignal("pull");
  function Route(props: { topic: string }) {
    data.useTopic(() => props.topic, receive);
    return <div />;
  }
  renderInDom(() => <><Show when={left()}><Route topic="pull" /></Show><Route topic={right()} /></>);
  const first = streams[0];
  expect(streams).toHaveLength(1);
  await vi.waitFor(() => expect(setTopics.mock.calls).toEqual([[["pull"]]]));
  first.baseline("11");
  first.connected();
  flush();
  expect(data.connectionState()).toBe("connected");
  first.event("12", ["pull"], 12);
  expect(receive.mock.calls).toEqual([[12], [12]]);

  setLeft(false);
  setRight("queue");
  flush();
  await vi.waitFor(() => expect(setTopics.mock.calls).toEqual([[["pull"]], [["queue"]]]));
  first.event("13", ["pull"], 13);
  expect(receive.mock.calls).toEqual([[12], [12]]);
  first.disconnected();
  flush();
  expect(data.connectionState()).toBe("reconnecting");
  expect(first.signal.aborted).toBe(true);
  first.event("99", ["queue"], 99);
  await vi.waitFor(() => expect(streams).toHaveLength(2));
  expect(streams[1]).toMatchObject({ lastEventId: "13", topics: ["queue"] });
  streams[1].event("14", ["pull", "queue"], 14);
  expect(receive.mock.calls).toEqual([[12], [12], [14]]);
  streams[1].unauthorized();
  flush();
  expect(data.sessionExpired()).toBe(true);
  expect(data.connectionState()).toBe("offline");
  expect(streams[1].signal.aborted).toBe(true);
  data.resumeSession("alice");
  expect(streams).toHaveLength(3);
  expect(streams[2].lastEventId).toBe("14");
});

test("browser transport keeps the handshake baseline across a disconnect and delivers intervening changes on reconnect", async () => {
  const streamId = "0194504a-0000-7000-8000-000000000001";
  const account = "account:0194504a-0000-7000-8000-000000000002";
  const frame = (id: number, event: string, data: unknown) =>
    `id: ${id}\nevent: ${event}\ndata: ${JSON.stringify(data)}\n\n`;
  const streamFrame = (id: number) => frame(id, "stream", { stream_id: streamId });
  const changeFrame = (id: number) =>
    frame(id, "change", { resource_key: account, kind: "account_changed", sequence: String(id) });
  const sseResponse = (chunks: string[]) => {
    const encoder = new TextEncoder();
    const body = new ReadableStream<Uint8Array>({
      start(controller) {
        for (const chunk of chunks) controller.enqueue(encoder.encode(chunk));
      },
    });
    return new Response(body, { headers: { "content-type": "text/event-stream" } });
  };
  let firstControl!: ReadableStreamDefaultController<Uint8Array>;
  const firstBody = new ReadableStream<Uint8Array>({ start(c) { firstControl = c; } });
  const getHeaders: Array<string | undefined> = [];
  let gets = 0;
  const eventFetch = async (request: Request) => {
    if (request.method === "GET") {
      gets++;
      getHeaders.push(request.headers.get("Last-Event-ID") ?? undefined);
      if (gets === 1) return new Response(firstBody, { headers: { "content-type": "text/event-stream" } });
      return sseResponse([streamFrame(41), changeFrame(42)]);
    }
    return Response.json(JSON.parse(await request.text()));
  };
  const transport = createBrowserEventTransport({ baseUrl: url, fetch: eventFetch, csrfToken: () => "token" });
  const data = createDataLayer({
    accountId: "alice", baseUrl: url, fetch: async () => Response.json({ ok: true }), transport,
  });
  onTestFinished(data.dispose);
  const received: string[] = [];
  function View() {
    data.useTopic(() => "account", (event) => received.push(event.sequence));
    return <div />;
  }
  renderInDom(() => <View />);
  firstControl.enqueue(new TextEncoder().encode(streamFrame(41)));
  await vi.waitFor(() => expect(data.connectionState()).toBe("connected"));
  expect(getHeaders).toEqual([undefined]);
  firstControl.close();
  await vi.waitFor(() => expect(received).toEqual(["42"]), { timeout: 5000 });
  expect(getHeaders).toEqual([undefined, "41"]);
});

test("browser transport coalesces a large delayed replay into a gap and reconnects from the highest replayed ID", async () => {
  const streamId = "0194504a-0000-7000-8000-000000000001";
  const account = "account:0194504a-0000-7000-8000-000000000002";
  const frame = (id: number, event: string, data: unknown) =>
    `id: ${id}\nevent: ${event}\ndata: ${JSON.stringify(data)}\n\n`;
  const streamFrame = (id: number) => frame(id, "stream", { stream_id: streamId });
  const changeFrame = (id: number) =>
    frame(id, "change", { resource_key: account, kind: "account_changed", sequence: String(id) });
  const sseResponse = (chunks: string[]) => {
    const encoder = new TextEncoder();
    const body = new ReadableStream<Uint8Array>({
      start(controller) {
        for (const chunk of chunks) controller.enqueue(encoder.encode(chunk));
      },
    });
    return new Response(body, { headers: { "content-type": "text/event-stream" } });
  };
  let firstControl!: ReadableStreamDefaultController<Uint8Array>;
  const firstBody = new ReadableStream<Uint8Array>({ start(c) { firstControl = c; } });
  let resolveFirstPost!: (value: Response) => void;
  const firstPost = new Promise<Response>((resolve) => {
    resolveFirstPost = resolve;
  });
  const getHeaders: Array<string | undefined> = [];
  let gets = 0;
  let posts = 0;
  const eventFetch = async (request: Request) => {
    if (request.method === "GET") {
      gets++;
      getHeaders.push(request.headers.get("Last-Event-ID") ?? undefined);
      if (gets === 1) return new Response(firstBody, { headers: { "content-type": "text/event-stream" } });
      return sseResponse([streamFrame(81), changeFrame(82)]);
    }
    posts++;
    const body = JSON.parse(await request.text());
    if (posts === 1) return firstPost;
    return Response.json(body);
  };
  const transport = createBrowserEventTransport({ baseUrl: url, fetch: eventFetch, csrfToken: () => "token" });
  const data = createDataLayer({
    accountId: "alice", baseUrl: url, fetch: async () => Response.json({ ok: true }), transport,
  });
  onTestFinished(data.dispose);
  const received: string[] = [];
  function View() {
    data.useTopic(() => "account", (event) => received.push(event.sequence));
    return <div />;
  }
  renderInDom(() => <View />);
  firstControl.enqueue(new TextEncoder().encode(streamFrame(41)));
  await vi.waitFor(() => expect(posts).toBe(1));
  firstControl.enqueue(new TextEncoder().encode(
    Array.from({ length: 40 }, (_, i) => changeFrame(42 + i)).join(""),
  ));
  await new Promise((resolve) => setTimeout(resolve, 20));
  resolveFirstPost(Response.json({ topics: ["account"] }));
  await vi.waitFor(() => expect(data.connectionState()).toBe("connected"));
  expect(received).toEqual([]);
  firstControl.close();
  await vi.waitFor(() => expect(received).toEqual(["82"]), { timeout: 5000 });
  expect(getHeaders).toEqual([undefined, "81"]);
});

test("a topics POST failure after the greeting still reconnects from the original handshake ID", async () => {
  const streamId = "0194504a-0000-7000-8000-000000000001";
  const account = "account:0194504a-0000-7000-8000-000000000002";
  const frame = (id: number, event: string, data: unknown) =>
    `id: ${id}\nevent: ${event}\ndata: ${JSON.stringify(data)}\n\n`;
  const streamFrame = (id: number) => frame(id, "stream", { stream_id: streamId });
  const changeFrame = (id: number) =>
    frame(id, "change", { resource_key: account, kind: "account_changed", sequence: String(id) });
  const sseResponse = (chunks: string[]) => {
    const encoder = new TextEncoder();
    const body = new ReadableStream<Uint8Array>({
      start(controller) {
        for (const chunk of chunks) controller.enqueue(encoder.encode(chunk));
      },
    });
    return new Response(body, { headers: { "content-type": "text/event-stream" } });
  };
  let firstControl!: ReadableStreamDefaultController<Uint8Array>;
  const firstBody = new ReadableStream<Uint8Array>({ start(c) { firstControl = c; } });
  let resolveFirstPost!: (value: Response) => void;
  const firstPost = new Promise<Response>((resolve) => {
    resolveFirstPost = resolve;
  });
  const getHeaders: Array<string | undefined> = [];
  let gets = 0;
  let posts = 0;
  const eventFetch = async (request: Request) => {
    if (request.method === "GET") {
      gets++;
      getHeaders.push(request.headers.get("Last-Event-ID") ?? undefined);
      if (gets === 1) return new Response(firstBody, { headers: { "content-type": "text/event-stream" } });
      return sseResponse([streamFrame(41), changeFrame(42)]);
    }
    posts++;
    const body = JSON.parse(await request.text());
    if (posts === 1) return firstPost;
    return Response.json(body);
  };
  const transport = createBrowserEventTransport({ baseUrl: url, fetch: eventFetch, csrfToken: () => "token" });
  const data = createDataLayer({
    accountId: "alice", baseUrl: url, fetch: async () => Response.json({ ok: true }), transport,
  });
  onTestFinished(data.dispose);
  const received: string[] = [];
  function View() {
    data.useTopic(() => "account", (event) => received.push(event.sequence));
    return <div />;
  }
  renderInDom(() => <View />);
  firstControl.enqueue(new TextEncoder().encode(streamFrame(41)));
  await vi.waitFor(() => expect(posts).toBe(1));
  expect(data.connectionState()).not.toBe("connected");
  resolveFirstPost(Response.json(
    { code: "unavailable", message: "Unavailable.", request_id: streamId },
    { status: 500 },
  ));
  await vi.waitFor(() => expect(received).toEqual(["42"]), { timeout: 5000 });
  expect(getHeaders).toEqual([undefined, "41"]);
});

test("browser transport does not signal connected when the initial topics POST fails, so repeated failures back off", async () => {
  const streamId = "0194504a-0000-7000-8000-000000000001";
  const sseResponse = (chunks: string[]) => {
    const encoder = new TextEncoder();
    const body = new ReadableStream<Uint8Array>({
      start(controller) {
        for (const chunk of chunks) controller.enqueue(encoder.encode(chunk));
      },
    });
    return new Response(body, { headers: { "content-type": "text/event-stream" } });
  };
  let posts = 0;
  const eventFetch = async (request: Request) => {
    if (request.method === "GET") {
      return sseResponse([`id: 1\nevent: stream\ndata: ${JSON.stringify({ stream_id: streamId })}\n\n`]);
    }
    posts++;
    return Response.json(
      { code: "unavailable", message: "Unavailable.", request_id: streamId },
      { status: 500 },
    );
  };
  const transport = createBrowserEventTransport({ baseUrl: url, fetch: eventFetch, csrfToken: () => "token" });
  const data = createDataLayer({
    accountId: "alice", baseUrl: url, fetch: async () => Response.json({ ok: true }), transport,
  });
  onTestFinished(data.dispose);
  function View() {
    data.useTopic(() => "account", () => {});
    return <div />;
  }
  renderInDom(() => <View />);
  await vi.waitFor(() => expect(posts).toBe(1));
  expect(data.connectionState()).toBe("reconnecting");
  await vi.waitFor(() => expect(posts).toBe(2), { timeout: 5000 });
  await vi.waitFor(() => expect(data.connectionState()).toBe("offline"));
});

test("an expired replay gap refetches active data and replaces the reconnect cursor", async () => {
  const streams: EventStream<never>[] = [];
  const fetch = vi.fn(async () => Response.json({ ok: true }))
    .mockImplementationOnce(async () => Response.json({ ok: false }));
  const data = createDataLayer({
    accountId: "alice", baseUrl: url, fetch,
    transport: { open(stream) { streams.push(stream); return { setTopics() {} }; } },
  });
  onTestFinished(data.dispose);
  const container = renderInDom(() => <Loading fallback="Loading">{healthView(data)}</Loading>);
  await vi.waitFor(() => expect(container.textContent).toBe("Unhealthy"));
  streams[0].gap("new-position");
  await vi.waitFor(() => expect(container.textContent).toBe("Healthy"));
  streams[0].disconnected();
  await vi.waitFor(() => expect(streams).toHaveLength(2));
  expect(streams[1].lastEventId).toBe("new-position");
  expect(fetch).toHaveBeenCalledTimes(2);
});

test("browser offline stops the stream, and online resumes without adding a second connection", () => {
  const online = vi.spyOn(navigator, "onLine", "get").mockReturnValue(true);
  const open = vi.fn((_stream: EventStream<never>) => ({ setTopics() {} }));
  const data = createDataLayer({ accountId: "alice", transport: { open } });
  onTestFinished(() => { data.dispose(); online.mockRestore(); });
  const [first] = open.mock.calls[0];
  first.connected();
  flush();
  expect(data.connectionState()).toBe("connected");
  online.mockReturnValue(false);
  window.dispatchEvent(new Event("offline"));
  flush();
  expect(first.signal.aborted).toBe(true);
  expect(data.connectionState()).toBe("offline");
  online.mockReturnValue(true);
  window.dispatchEvent(new Event("online"));
  window.dispatchEvent(new Event("online"));
  flush();
  expect(open).toHaveBeenCalledTimes(2);
  expect(data.connectionState()).toBe("reconnecting");
});

test("an authenticated Solid owner can create and dispose the tab connection", () => {
  const open = vi.fn((_stream: EventStream<never>) => ({ setTopics() {} }));
  const [signedIn, setSignedIn] = createSignal(true);
  function Authenticated() {
    const data = createDataLayer({ accountId: "alice", transport: { open } });
    onCleanup(data.dispose);
    return <output>{data.connectionState()}</output>;
  }
  const container = renderInDom(() => <Show when={signedIn()}><Authenticated /></Show>);
  expect(container.textContent).toBe("reconnecting");
  expect(open).toHaveBeenCalledOnce();
  const [stream] = open.mock.calls[0];
  setSignedIn(false);
  flush();
  expect(container.textContent).toBe("");
  expect(stream.signal.aborted).toBe(true);
});
