import { onTestFinished, test, vi, expect } from "vitest";
import type { EventStream } from "./events";
import { createBrowserEventTransport, type BrowserEvent } from "./browser-events";

const BASE = location.origin;

test("event subscriptions reject a foreign origin before reading proof", () => {
  const csrfToken = vi.fn();
  expect(() => createBrowserEventTransport({ baseUrl: "https://other.example", csrfToken })).toThrow(/origin/);
  expect(csrfToken).not.toHaveBeenCalled();
});
const STREAM_ID = "0194504a-0000-7000-8000-000000000001";
const USER = "0194504a-0000-7000-8000-000000000002";
const ACCOUNT = `account:${USER}`;

function frame(id: number, event: string, data: unknown): string {
  return `id: ${id}\nevent: ${event}\ndata: ${JSON.stringify(data)}\n\n`;
}

const streamFrame = (id: number) => frame(id, "stream", { stream_id: STREAM_ID });
const changeFrame = (id: number) =>
  frame(id, "change", { resource_key: ACCOUNT, kind: "account_changed", sequence: String(id) });
const refetchFrame = (id: number) => frame(id, "refetch", { reason: "cursor_expired" });

function sseResponse(chunks: string[], close = true): Response {
  const encoder = new TextEncoder();
  const body = new ReadableStream<Uint8Array>({
    start(controller) {
      for (const chunk of chunks) controller.enqueue(encoder.encode(chunk));
      if (close) controller.close();
    },
  });
  return new Response(body, { headers: { "content-type": "text/event-stream" } });
}

function controlledSse() {
  let controller!: ReadableStreamDefaultController<Uint8Array>;
  const body = new ReadableStream<Uint8Array>({
    start(c) {
      controller = c;
    },
  });
  return {
    response: new Response(body, { headers: { "content-type": "text/event-stream" } }),
    push(text: string) {
      controller.enqueue(new TextEncoder().encode(text));
    },
    close() {
      controller.close();
    },
  };
}

type Captured = { requests: Request[]; fetch: (request: Request) => Promise<Response> };

function capture(handler: (request: Request) => Promise<Response> | Response): Captured {
  const requests: Request[] = [];
  return {
    requests,
    fetch: async (request) => {
      requests.push(request);
      return handler(request);
    },
  };
}

function makeStream(topics: readonly string[], lastEventId?: string) {
  const controller = new AbortController();
  onTestFinished(() => controller.abort());
  const stream: EventStream<BrowserEvent> = {
    signal: controller.signal,
    lastEventId,
    topics,
    baseline: vi.fn(),
    connected: vi.fn(),
    event: vi.fn(),
    gap: vi.fn(),
    disconnected: vi.fn(),
    unauthorized: vi.fn(),
  };
  return { stream, controller };
}

async function readBody(request: Request): Promise<unknown> {
  return JSON.parse(await request.text());
}

test("sends Last-Event-ID verbatim, posts initial topics after the stream frame, and delivers changes split across chunks", async () => {
  let csrfReads = 0;
  const postBodies: unknown[] = [];
  const { requests, fetch } = capture(async (request) => {
    if (request.method === "GET") {
      return sseResponse(
        [
          "id: 41\nev",
          'ent: stream\ndata: {"stream_id":"' + STREAM_ID + '"}\n\nid: 42\nevent: change\ndata: {"resource_key":"' + ACCOUNT + '","kind":"account_changed","sequence":"42"}\n',
          "\n",
        ],
        false,
      );
    }
    const body = await readBody(request);
    postBodies.push(body);
    return Response.json(body);
  });
  const transport = createBrowserEventTransport({
    baseUrl: BASE,
    fetch,
    csrfToken: () => `token-${++csrfReads}`,
  });
  const { stream } = makeStream(["account"], "41");
  transport.open(stream);

  await vi.waitFor(() => expect(stream.event).toHaveBeenCalledOnce());
  expect(stream.connected).toHaveBeenCalledOnce();
  expect(stream.gap).not.toHaveBeenCalled();
  expect(stream.disconnected).not.toHaveBeenCalled();
  expect(stream.event).toHaveBeenCalledWith("42", ["account"], {
    resource_key: ACCOUNT,
    kind: "account_changed",
    sequence: "42",
  });

  const get = requests.find((request) => request.method === "GET")!;
  expect(get.url).toBe(`${BASE}/api/v1/events`);
  expect(get.headers.get("Last-Event-ID")).toBe("41");
  const post = requests.find((request) => request.method === "POST")!;
  expect(post.redirect).toBe("manual");
  expect(post.url).toBe(`${BASE}/api/v1/events/${STREAM_ID}/topics`);
  expect(post.headers.get("X-CSRF-Token")).toBe("token-1");
  expect(postBodies).toEqual([{ topics: ["account"] }]);
});

test("the handshake baseline is reported immediately, before the initial topics POST resolves", async () => {
  let resolvePost!: (value: Response) => void;
  const pendingPost = new Promise<Response>((resolve) => {
    resolvePost = resolve;
  });
  const { fetch } = capture(async (request) => {
    if (request.method === "GET") return sseResponse([streamFrame(41), changeFrame(42)], false);
    await readBody(request);
    return pendingPost;
  });
  const transport = createBrowserEventTransport({ baseUrl: BASE, fetch, csrfToken: () => "token" });
  const { stream } = makeStream(["account"]);
  transport.open(stream);
  await vi.waitFor(() => expect(stream.baseline).toHaveBeenCalledWith("41"));
  expect(stream.connected).not.toHaveBeenCalled();
  expect(stream.event).not.toHaveBeenCalled();
  resolvePost(Response.json({ topics: ["account"] }));
  await vi.waitFor(() => expect(stream.connected).toHaveBeenCalledOnce());
  await vi.waitFor(() => expect(stream.event).toHaveBeenCalledOnce());
  expect(stream.event).toHaveBeenCalledWith("42", ["account"], expect.objectContaining({ sequence: "42" }));
});

test("a fresh open sends no Last-Event-ID and posts the account topic only when subscribed", async () => {
  const postBodies: unknown[] = [];
  const { requests, fetch } = capture(async (request) => {
    if (request.method === "GET") return sseResponse([streamFrame(0)], false);
    const body = await readBody(request);
    postBodies.push(body);
    return Response.json(body);
  });
  const transport = createBrowserEventTransport({ baseUrl: BASE, fetch, csrfToken: () => "token" });
  const { stream } = makeStream(["account"]);
  const handle = transport.open(stream);
  await vi.waitFor(() => expect(stream.connected).toHaveBeenCalledOnce());
  expect(requests[0].headers.has("Last-Event-ID")).toBe(false);

  handle.setTopics(["pull"]);
  await vi.waitFor(() => expect(postBodies).toHaveLength(2));
  expect(postBodies).toEqual([{ topics: ["account"] }, { topics: [] }]);

  handle.setTopics(["account", "pull"]);
  await vi.waitFor(() => expect(postBodies).toHaveLength(3));
  expect(postBodies[2]).toEqual({ topics: ["account"] });
});

test("heartbeats are ignored and do not advance the cursor", async () => {
  const { fetch } = capture(async (request) => {
    if (request.method === "GET") {
      return sseResponse([streamFrame(3), ": heartbeat\n\n", changeFrame(4)], false);
    }
    return Response.json(await readBody(request));
  });
  const transport = createBrowserEventTransport({ baseUrl: BASE, fetch, csrfToken: () => "token" });
  const { stream } = makeStream(["account"]);
  transport.open(stream);
  await vi.waitFor(() => expect(stream.event).toHaveBeenCalledOnce());
  expect(stream.event).toHaveBeenCalledWith("4", ["account"], expect.objectContaining({ sequence: "4" }));
  expect(stream.gap).not.toHaveBeenCalled();
  expect(stream.disconnected).not.toHaveBeenCalled();
});

test("a refetch frame reports a gap at the new head and the stream continues", async () => {
  const { fetch } = capture(async (request) => {
    if (request.method === "GET") {
      return sseResponse([streamFrame(5), refetchFrame(9), changeFrame(10)], false);
    }
    return Response.json(await readBody(request));
  });
  const transport = createBrowserEventTransport({ baseUrl: BASE, fetch, csrfToken: () => "token" });
  const { stream } = makeStream(["account"], "5");
  transport.open(stream);
  await vi.waitFor(() => expect(stream.event).toHaveBeenCalledOnce());
  expect(stream.gap).toHaveBeenCalledWith("9");
  expect(stream.event).toHaveBeenCalledWith("10", ["account"], expect.objectContaining({ sequence: "10" }));
  expect(stream.disconnected).not.toHaveBeenCalled();
});

test("a resumed stream starting at a different head reports a gap", async () => {
  const { fetch } = capture(async (request) => {
    if (request.method === "GET") return sseResponse([streamFrame(7), changeFrame(8)], false);
    return Response.json(await readBody(request));
  });
  const transport = createBrowserEventTransport({ baseUrl: BASE, fetch, csrfToken: () => "token" });
  const { stream } = makeStream(["account"], "5");
  transport.open(stream);
  await vi.waitFor(() => expect(stream.connected).toHaveBeenCalledOnce());
  expect(stream.gap).toHaveBeenCalledWith("7");
  await vi.waitFor(() => expect(stream.event).toHaveBeenCalledOnce());
});

test("duplicate and stale change frames are dropped on reconnect", async () => {
  const { fetch } = capture(async (request) => {
    if (request.method === "GET") {
      return sseResponse([streamFrame(11), changeFrame(11), changeFrame(12)], false);
    }
    return Response.json(await readBody(request));
  });
  const transport = createBrowserEventTransport({ baseUrl: BASE, fetch, csrfToken: () => "token" });
  const { stream } = makeStream(["account"], "11");
  transport.open(stream);
  await vi.waitFor(() => expect(stream.event).toHaveBeenCalledOnce());
  expect(stream.event).toHaveBeenCalledWith("12", ["account"], expect.objectContaining({ sequence: "12" }));
});

test("a change whose sequence does not match its SSE id disconnects the stream", async () => {
  const { fetch } = capture(async (request) => {
    if (request.method === "GET") {
      return sseResponse([
        streamFrame(1),
        frame(2, "change", { resource_key: ACCOUNT, kind: "account_changed", sequence: "3" }),
      ]);
    }
    return Response.json(await readBody(request));
  });
  const transport = createBrowserEventTransport({ baseUrl: BASE, fetch, csrfToken: () => "token" });
  const { stream } = makeStream(["account"]);
  transport.open(stream);
  await vi.waitFor(() => expect(stream.disconnected).toHaveBeenCalledOnce());
  expect(stream.event).not.toHaveBeenCalled();
});

test("a malformed stream frame disconnects before any callback", async () => {
  const { fetch } = capture(async (request) => {
    if (request.method === "GET") {
      return sseResponse([frame(1, "stream", { stream_id: "not-a-uuid" })]);
    }
    return Response.json(await readBody(request));
  });
  const transport = createBrowserEventTransport({ baseUrl: BASE, fetch, csrfToken: () => "token" });
  const { stream } = makeStream(["account"]);
  transport.open(stream);
  await vi.waitFor(() => expect(stream.disconnected).toHaveBeenCalledOnce());
  expect(stream.connected).not.toHaveBeenCalled();
});

test("a 401 on the GET reports unauthorized and never disconnects", async () => {
  const { requests, fetch } = capture(async (request) => {
    if (request.method === "GET") {
      return Response.json({ code: "unauthenticated", message: "Sign in.", request_id: STREAM_ID }, { status: 401 });
    }
    throw new Error("topics must not be posted");
  });
  const transport = createBrowserEventTransport({ baseUrl: BASE, fetch, csrfToken: () => "token" });
  const { stream } = makeStream(["account"]);
  transport.open(stream);
  await vi.waitFor(() => expect(stream.unauthorized).toHaveBeenCalledOnce());
  expect(stream.disconnected).not.toHaveBeenCalled();
  expect(requests).toHaveLength(1);
});

test("EOF after the initial topics POST disconnects", async () => {
  let control!: ReturnType<typeof controlledSse>;
  const { fetch } = capture(async (request) => {
    if (request.method === "GET") return control.response;
    return Response.json(await readBody(request));
  });
  const transport = createBrowserEventTransport({ baseUrl: BASE, fetch, csrfToken: () => "token" });
  const first = makeStream(["account"]);
  control = controlledSse();
  transport.open(first.stream);
  control.push(streamFrame(2));
  await vi.waitFor(() => expect(first.stream.connected).toHaveBeenCalledOnce());
  control.close();
  await vi.waitFor(() => expect(first.stream.disconnected).toHaveBeenCalledOnce());
  expect(first.stream.baseline).toHaveBeenCalledWith("2");
  expect(first.stream.connected).toHaveBeenCalledOnce();
});

test("aborting mid-stream reports neither disconnected nor unauthorized", async () => {
  let control!: ReturnType<typeof controlledSse>;
  const { fetch } = capture(async (request) => {
    if (request.method === "GET") return control.response;
    return Response.json(await readBody(request));
  });
  const transport = createBrowserEventTransport({ baseUrl: BASE, fetch, csrfToken: () => "token" });
  const { stream, controller } = makeStream(["account"]);
  control = controlledSse();
  transport.open(stream);
  control.push(streamFrame(1));
  await vi.waitFor(() => expect(stream.connected).toHaveBeenCalledOnce());
  controller.abort();
  await Promise.resolve();
  expect(stream.disconnected).not.toHaveBeenCalled();
  expect(stream.unauthorized).not.toHaveBeenCalled();
});

test("topic replacements are serialized and only the latest in-flight change is sent", async () => {
  let csrfReads = 0;
  let resolveFirst!: (value: Response) => void;
  const firstPost = new Promise<Response>((resolve) => {
    resolveFirst = resolve;
  });
  const postBodies: unknown[] = [];
  const { requests, fetch } = capture(async (request) => {
    if (request.method === "GET") return sseResponse([streamFrame(1)], false);
    const body = await readBody(request);
    postBodies.push(body);
    if (postBodies.length === 1) return firstPost;
    return Response.json(body);
  });
  const transport = createBrowserEventTransport({
    baseUrl: BASE,
    fetch,
    csrfToken: () => `token-${++csrfReads}`,
  });
  const { stream } = makeStream(["account"]);
  const handle = transport.open(stream);
  await vi.waitFor(() => expect(requests.filter((request) => request.method === "POST")).toHaveLength(1));
  handle.setTopics([]);
  handle.setTopics(["account"]);
  handle.setTopics([]);
  resolveFirst(Response.json({ topics: ["account"] }));
  await vi.waitFor(() => expect(requests.filter((request) => request.method === "POST")).toHaveLength(2));
  expect(postBodies).toEqual([{ topics: ["account"] }, { topics: [] }]);
  const posts = requests.filter((request) => request.method === "POST");
  expect(posts[0].headers.get("X-CSRF-Token")).toBe("token-1");
  expect(posts[1].headers.get("X-CSRF-Token")).toBe("token-2");
});

test("setTopics before the stream frame waits for the stream ID and sends once", async () => {
  let control!: ReturnType<typeof controlledSse>;
  const postBodies: unknown[] = [];
  const { requests, fetch } = capture(async (request) => {
    if (request.method === "GET") return control.response;
    const body = await readBody(request);
    postBodies.push(body);
    return Response.json(body);
  });
  const transport = createBrowserEventTransport({ baseUrl: BASE, fetch, csrfToken: () => "token" });
  const { stream } = makeStream(["account"]);
  control = controlledSse();
  const handle = transport.open(stream);
  handle.setTopics(["account"]);
  await Promise.resolve();
  expect(requests.filter((request) => request.method === "POST")).toHaveLength(0);
  control.push(streamFrame(4));
  await vi.waitFor(() => expect(requests.filter((request) => request.method === "POST")).toHaveLength(1));
  expect(postBodies).toEqual([{ topics: ["account"] }]);
});

test("a 401 on the topic POST reports unauthorized", async () => {
  const { fetch } = capture(async (request) => {
    if (request.method === "GET") return sseResponse([streamFrame(1)], false);
    return Response.json(
      { code: "unauthenticated", message: "Sign in.", request_id: STREAM_ID },
      { status: 401 },
    );
  });
  const transport = createBrowserEventTransport({ baseUrl: BASE, fetch, csrfToken: () => "token" });
  const { stream } = makeStream(["account"]);
  transport.open(stream);
  await vi.waitFor(() => expect(stream.unauthorized).toHaveBeenCalledOnce());
  expect(stream.disconnected).not.toHaveBeenCalled();
});

test("EOF before the initial topics POST resolves disconnects from the handshake baseline, and a late POST does not signal", async () => {
  let control!: ReturnType<typeof controlledSse>;
  let resolvePost!: (value: Response) => void;
  const pendingPost = new Promise<Response>((resolve) => {
    resolvePost = resolve;
  });
  const { requests, fetch } = capture(async (request) => {
    if (request.method === "GET") return control.response;
    await readBody(request);
    return pendingPost;
  });
  const transport = createBrowserEventTransport({ baseUrl: BASE, fetch, csrfToken: () => "token" });
  const { stream } = makeStream(["account"]);
  control = controlledSse();
  transport.open(stream);
  control.push(streamFrame(41));
  await vi.waitFor(() => expect(stream.baseline).toHaveBeenCalledWith("41"));
  await vi.waitFor(() => expect(requests.filter((request) => request.method === "POST")).toHaveLength(1));
  expect(stream.connected).not.toHaveBeenCalled();
  control.close();
  await vi.waitFor(() => expect(stream.disconnected).toHaveBeenCalledOnce());
  expect(requests.find((request) => request.method === "POST")!.signal.aborted).toBe(true);
  resolvePost(Response.json({ topics: ["account"] }));
  await Promise.resolve();
  await Promise.resolve();
  expect(stream.connected).not.toHaveBeenCalled();
  expect(stream.event).not.toHaveBeenCalled();
});

test("an initial topics POST that never settles times out and disconnects", async () => {
  const { fetch } = capture(async (request) => {
    if (request.method === "GET") return sseResponse([streamFrame(1)], false);
    await readBody(request);
    return new Promise<Response>(() => {});
  });
  const transport = createBrowserEventTransport({
    baseUrl: BASE,
    fetch,
    csrfToken: () => "token",
    postTimeoutMs: 20,
  });
  const { stream } = makeStream(["account"]);
  transport.open(stream);
  await vi.waitFor(() => expect(stream.disconnected).toHaveBeenCalledOnce());
  expect(stream.baseline).toHaveBeenCalledWith("1");
  expect(stream.connected).not.toHaveBeenCalled();
});

test("a subsequent topics POST that never settles times out and disconnects", async () => {
  let posts = 0;
  const { fetch } = capture(async (request) => {
    if (request.method === "GET") return sseResponse([streamFrame(1)], false);
    const body = await readBody(request);
    posts++;
    if (posts === 1) return Response.json(body);
    return new Promise<Response>(() => {});
  });
  const transport = createBrowserEventTransport({
    baseUrl: BASE,
    fetch,
    csrfToken: () => "token",
    postTimeoutMs: 20,
  });
  const { stream } = makeStream(["account"]);
  const handle = transport.open(stream);
  await vi.waitFor(() => expect(stream.connected).toHaveBeenCalledOnce());
  handle.setTopics([]);
  await vi.waitFor(() => expect(stream.disconnected).toHaveBeenCalledOnce());
  expect(stream.unauthorized).not.toHaveBeenCalled();
});

test("an oversized partial frame disconnects instead of buffering without bound", async () => {
  let control!: ReturnType<typeof controlledSse>;
  const { fetch } = capture(async (request) => {
    if (request.method === "GET") return control.response;
    return Response.json(await readBody(request));
  });
  const transport = createBrowserEventTransport({ baseUrl: BASE, fetch, csrfToken: () => "token" });
  const { stream } = makeStream(["account"]);
  control = controlledSse();
  transport.open(stream);
  control.push(`id: 1\nevent: stream\ndata: ${"x".repeat(20_000)}`);
  await vi.waitFor(() => expect(stream.disconnected).toHaveBeenCalledOnce());
  expect(stream.baseline).not.toHaveBeenCalled();
});

test("an oversized complete frame disconnects instead of being processed", async () => {
  const padded = `id: 1\nevent: stream\n: ${"x".repeat(20_000)}\ndata: {"stream_id":"${STREAM_ID}"}\n\n`;
  const { fetch } = capture(async (request) => {
    if (request.method === "GET") return sseResponse([padded], false);
    return Response.json(await readBody(request));
  });
  const transport = createBrowserEventTransport({ baseUrl: BASE, fetch, csrfToken: () => "token" });
  const { stream } = makeStream(["account"]);
  transport.open(stream);
  await vi.waitFor(() => expect(stream.disconnected).toHaveBeenCalledOnce());
  expect(stream.baseline).not.toHaveBeenCalled();
  expect(stream.connected).not.toHaveBeenCalled();
});

test("more queued frames than the pending limit while the initial POST is in flight coalesce into a gap on POST acceptance", async () => {
  let resolvePost!: (value: Response) => void;
  const pendingPost = new Promise<Response>((resolve) => {
    resolvePost = resolve;
  });
  const batch = streamFrame(1) + Array.from({ length: 33 }, (_, i) => changeFrame(2 + i)).join("");
  const { fetch } = capture(async (request) => {
    if (request.method === "GET") return sseResponse([batch], false);
    await readBody(request);
    return pendingPost;
  });
  const transport = createBrowserEventTransport({ baseUrl: BASE, fetch, csrfToken: () => "token" });
  const { stream } = makeStream(["account"]);
  transport.open(stream);
  await vi.waitFor(() => expect(stream.baseline).toHaveBeenCalledWith("1"));
  await new Promise((resolve) => setTimeout(resolve, 10));
  expect(stream.connected).not.toHaveBeenCalled();
  expect(stream.event).not.toHaveBeenCalled();
  expect(stream.gap).not.toHaveBeenCalled();
  resolvePost(Response.json({ topics: ["account"] }));
  await vi.waitFor(() => expect(stream.connected).toHaveBeenCalledOnce());
  expect(stream.gap).toHaveBeenCalledWith("34");
  expect(stream.event).not.toHaveBeenCalled();
  expect(stream.disconnected).not.toHaveBeenCalled();
});

test("a delayed initial POST with more than the pending limit of replay then live frames coalesces, then delivers live frames", async () => {
  let control!: ReturnType<typeof controlledSse>;
  let resolvePost!: (value: Response) => void;
  const pendingPost = new Promise<Response>((resolve) => {
    resolvePost = resolve;
  });
  const { requests, fetch } = capture(async (request) => {
    if (request.method === "GET") return control.response;
    await readBody(request);
    return pendingPost;
  });
  const transport = createBrowserEventTransport({ baseUrl: BASE, fetch, csrfToken: () => "token" });
  const { stream } = makeStream(["account"]);
  control = controlledSse();
  transport.open(stream);
  control.push(streamFrame(1));
  await vi.waitFor(() => expect(stream.baseline).toHaveBeenCalledWith("1"));
  await vi.waitFor(() => expect(requests.filter((request) => request.method === "POST")).toHaveLength(1));
  control.push(Array.from({ length: 2048 }, (_, i) => changeFrame(2 + i)).join(""));
  await new Promise((resolve) => setTimeout(resolve, 10));
  expect(stream.connected).not.toHaveBeenCalled();
  resolvePost(Response.json({ topics: ["account"] }));
  await vi.waitFor(() => expect(stream.connected).toHaveBeenCalledOnce());
  expect(stream.gap).toHaveBeenCalledWith("2049");
  expect(stream.event).not.toHaveBeenCalled();
  control.push(changeFrame(2050));
  await vi.waitFor(() => expect(stream.event).toHaveBeenCalledOnce());
  expect(stream.event).toHaveBeenCalledWith("2050", ["account"], expect.objectContaining({ sequence: "2050" }));
  expect(stream.disconnected).not.toHaveBeenCalled();
});

test("a coalesced backlog does not advance the cursor when the initial POST fails", async () => {
  let control!: ReturnType<typeof controlledSse>;
  let resolvePost!: (value: Response) => void;
  const pendingPost = new Promise<Response>((resolve) => {
    resolvePost = resolve;
  });
  const { fetch } = capture(async (request) => {
    if (request.method === "GET") return control.response;
    await readBody(request);
    return pendingPost;
  });
  const transport = createBrowserEventTransport({ baseUrl: BASE, fetch, csrfToken: () => "token" });
  const { stream } = makeStream(["account"]);
  control = controlledSse();
  transport.open(stream);
  control.push(streamFrame(1));
  await vi.waitFor(() => expect(stream.baseline).toHaveBeenCalledWith("1"));
  control.push(Array.from({ length: 40 }, (_, i) => changeFrame(2 + i)).join(""));
  await new Promise((resolve) => setTimeout(resolve, 10));
  resolvePost(Response.json(
    { code: "unavailable", message: "Unavailable.", request_id: STREAM_ID },
    { status: 500 },
  ));
  await vi.waitFor(() => expect(stream.disconnected).toHaveBeenCalledOnce());
  expect(stream.connected).not.toHaveBeenCalled();
  expect(stream.gap).not.toHaveBeenCalled();
  expect(stream.event).not.toHaveBeenCalled();
});

test("a malformed frame in a coalescing backlog disconnects instead of becoming the highest sequence", async () => {
  let control!: ReturnType<typeof controlledSse>;
  const { fetch } = capture(async (request) => {
    if (request.method === "GET") return control.response;
    await readBody(request);
    return new Promise<Response>(() => {});
  });
  const transport = createBrowserEventTransport({ baseUrl: BASE, fetch, csrfToken: () => "token" });
  const { stream } = makeStream(["account"]);
  control = controlledSse();
  transport.open(stream);
  control.push(streamFrame(1));
  await vi.waitFor(() => expect(stream.baseline).toHaveBeenCalledWith("1"));
  control.push(
    Array.from({ length: 33 }, (_, i) => changeFrame(2 + i)).join("") +
      frame(35, "change", { resource_key: ACCOUNT, kind: "account_changed", sequence: "999" }),
  );
  await vi.waitFor(() => expect(stream.disconnected).toHaveBeenCalledOnce());
  expect(stream.connected).not.toHaveBeenCalled();
  expect(stream.gap).not.toHaveBeenCalled();
  expect(stream.event).not.toHaveBeenCalled();
});

test("a large chunk of valid live frames makes progress without disconnecting", async () => {
  let control!: ReturnType<typeof controlledSse>;
  const { fetch } = capture(async (request) => {
    if (request.method === "GET") return control.response;
    return Response.json(await readBody(request));
  });
  const transport = createBrowserEventTransport({ baseUrl: BASE, fetch, csrfToken: () => "token" });
  const { stream } = makeStream(["account"]);
  control = controlledSse();
  transport.open(stream);
  control.push(streamFrame(1));
  await vi.waitFor(() => expect(stream.connected).toHaveBeenCalledOnce());
  control.push(Array.from({ length: 1025 }, (_, i) => changeFrame(2 + i)).join(""));
  await vi.waitFor(() => expect(stream.event).toHaveBeenCalledTimes(1025));
  expect(stream.event).toHaveBeenLastCalledWith("1026", ["account"], expect.anything());
  expect(stream.disconnected).not.toHaveBeenCalled();
});

test("a rejected topic POST disconnects so the stream can reopen", async () => {
  const { fetch } = capture(async (request) => {
    if (request.method === "GET") return sseResponse([streamFrame(1)], false);
    return Response.json(
      { code: "not_found", message: "Not found.", request_id: STREAM_ID },
      { status: 404 },
    );
  });
  const transport = createBrowserEventTransport({ baseUrl: BASE, fetch, csrfToken: () => "token" });
  const { stream } = makeStream(["account"]);
  transport.open(stream);
  await vi.waitFor(() => expect(stream.disconnected).toHaveBeenCalledOnce());
  expect(stream.unauthorized).not.toHaveBeenCalled();
});
