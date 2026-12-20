import { once } from "node:events";
import { createServer } from "node:http";
import { Loading } from "solid-js";
import { expect, onTestFinished, test, vi } from "vitest";
// @ts-expect-error The shared fixture tool is JavaScript.
import { canvasEvents, createOperations } from "../../tools/fixtures/canvas.mjs";
// @ts-expect-error The shared fixture tool is JavaScript.
import { fixtureMiddleware } from "../../tools/fixtures/server.mjs";
import generated from "../api/openapi.json";
import { renderInDom } from "../test/render";
import { apiData, createDataLayer, defineResource, type EventTransport } from ".";

// Keep the synthetic replay format separate from the live event operation.
const fixturePath = "/api/v1/scripted-events";
const pull = "jonas/braid/pulls/1284";
type Frame = { id: number; data: { resource_key: string; kind: string; sequence: number } };

test("BRA-38 scripted events keep a generated API read fresh and replay using the last SSE ID", async () => {
  const cursors: Array<number | undefined> = [];
  let reads = 0;
  const middleware = fixtureMiddleware({
    ...generated,
    paths: {
      ...generated.paths,
      [fixturePath]: {
        get: {
          operationId: "ScriptedEvents",
          parameters: [{ in: "header", name: "Last-Event-ID", schema: { type: "integer", minimum: 0 } }],
          responses: {
            200: {
              description: "Scripted fixture stream.",
              content: { "text/event-stream": { schema: { type: "string", pattern: "^id: [0-9]+\\ndata: " } } },
            },
          },
        },
      },
    },
  }, {
    ...createOperations(),
    Health: () => ({ status: 200, body: { ok: ++reads === 1 } }),
    ScriptedEvents: ({ header }: { header: Record<string, number | undefined> }) => {
      const cursor = header["last-event-id"];
      cursors.push(cursor);
      return { status: 200, events: canvasEvents.filter(({ id }: Frame) => id > (cursor ?? 0)) };
    },
  });
  const server = createServer((req, res) => middleware(req, res, () => res.writeHead(404).end()));
  onTestFinished(() => { server.close(); server.closeAllConnections(); });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const address = server.address();
  if (!address || typeof address === "string") throw new Error("Expected TCP listener");
  const baseUrl = `http://127.0.0.1:${address.port}`;
  const open = Promise.withResolvers<void>();
  const replay = Promise.withResolvers<void>();

  // Only this test knows how to decode BRA-38's synthetic data. No app
  // transport assumes its fields, filtering model or absence of an SSE gap.
  const transport: EventTransport<Frame["data"]> = {
    open(stream) {
      let topics = stream.topics;
      void (async () => {
        await (stream.lastEventId ? replay.promise : open.promise);
        stream.signal.throwIfAborted();
        const headers = stream.lastEventId ? { "Last-Event-ID": stream.lastEventId } : undefined;
        const response = await fetch(`${baseUrl}${fixturePath}`, { headers, signal: stream.signal });
        if (!response.ok || !response.body) throw new Error("Fixture stream did not open");
        stream.connected(stream.lastEventId ?? "0");
        const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
        try {
          let buffer = "";
          while (true) {
            const next = await reader.read();
            if (next.done) break;
            buffer += next.value;
            const frames = buffer.split("\n\n");
            buffer = frames.pop()!;
            for (const frame of frames) {
              const [id, payload] = frame.split("\n");
              const event: Frame["data"] = JSON.parse(payload.slice("data: ".length));
              if (topics.includes(event.resource_key)) stream.event(id.slice("id: ".length), [event.resource_key], event);
              if (event.sequence === 1) {
                stream.disconnected();
                return;
              }
            }
          }
        } finally {
          reader.releaseLock();
        }
      })().catch(() => stream.disconnected());
      return { setTopics(next) { topics = next; } };
    },
  };
  const data = createDataLayer({ accountId: "alice", baseUrl, transport });
  onTestFinished(data.dispose);
  const health = defineResource(async (api, _key: readonly [], signal) => apiData(await api.GET("/healthz", { signal })));
  const received: number[] = [];
  function View() {
    const value = data.useResource(health, (): [] => []);
    data.useTopic(() => pull, (event) => {
      received.push(event.sequence);
      if (event.sequence === 1) data.invalidate(health, []);
      else data.patch(health, [], () => ({ ok: true }));
    });
    return <output>{value().ok ? "Healthy" : "Unhealthy"}</output>;
  }
  const container = renderInDom(() => <Loading fallback="Loading"><View /></Loading>);
  await vi.waitFor(() => expect(container.textContent).toBe("Healthy"));
  open.resolve();
  await vi.waitFor(() => expect(container.textContent).toBe("Unhealthy"));
  replay.resolve();
  await vi.waitFor(() => expect(received).toEqual([1, 2]));
  await vi.waitFor(() => expect(container.textContent).toBe("Healthy"));
  expect(cursors).toEqual([undefined, 1]);
  expect(reads).toBe(2);
});
