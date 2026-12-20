import { createApiClient } from "../api/client";
import type { components } from "../api/schema";
import type { EventStream, EventTransport } from "./events";

/** The decoded `change` payload, narrowed from the generated schema union. */
export type BrowserEvent = Extract<
  components["schemas"]["EventPayload"],
  { kind: "account_changed" }
>;

export interface BrowserEventTransportOptions {
  /** Fetch for the SSE GET and the generated client's topic POSTs. */
  fetch?: (request: Request) => Promise<Response>;
  /** Read at each topic POST send, so a rotated session token is used. */
  csrfToken: () => string | undefined;
  /** Same-origin base for the event routes. Defaults to location.origin. */
  baseUrl?: string;
}

const DECIMAL = /^(0|[1-9][0-9]*)$/;
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const MAX_SEQUENCE = 9223372036854775807n;

/** M0 supports only the viewer's account topic. */
function accountTopics(topics: readonly string[]): Array<"account"> {
  return topics.includes("account") ? ["account"] : [];
}

function sameTopics(a: readonly string[], b: readonly string[]): boolean {
  return a.length === b.length && a.every((topic, i) => topic === b[i]);
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function hasExactly(record: Record<string, unknown>, keys: readonly string[]): boolean {
  const actual = Object.keys(record).sort();
  const expected = [...keys].sort();
  return actual.length === expected.length && actual.every((key, i) => key === expected[i]);
}

/** Canonical decimal text only: no sign, no leading zeros, within i64. */
function parseSequence(text: string): bigint | undefined {
  if (!DECIMAL.test(text)) return undefined;
  const value = BigInt(text);
  return value <= MAX_SEQUENCE ? value : undefined;
}

/** Split off one complete SSE frame, or return undefined while it is partial. */
function takeFrame(buffer: string): { frame: string; rest: string } | undefined {
  const doubleNewline = buffer.indexOf("\n\n");
  const crlf = buffer.indexOf("\r\n\r\n");
  if (crlf !== -1 && (doubleNewline === -1 || crlf < doubleNewline)) {
    return { frame: buffer.slice(0, crlf), rest: buffer.slice(crlf + 4) };
  }
  if (doubleNewline === -1) return undefined;
  return { frame: buffer.slice(0, doubleNewline), rest: buffer.slice(doubleNewline + 2) };
}

export function createBrowserEventTransport(
  options: BrowserEventTransportOptions,
): EventTransport<BrowserEvent> {
  const baseUrl = options.baseUrl ?? (typeof location === "undefined" ? undefined : location.origin);
  if (!baseUrl) throw new Error("createBrowserEventTransport requires a baseUrl outside a browser");
  const fetchRequest =
    options.fetch ?? ((request: Request) => globalThis.fetch(request));
  const client = createApiClient({ baseUrl, fetch: fetchRequest });

  return {
    open(stream: EventStream<BrowserEvent>) {
      let streamId: string | undefined;
      let seen: bigint | undefined;
      let pending: Array<"account"> | undefined = accountTopics(stream.topics);
      let sent: Array<"account"> | undefined;
      let posting = false;
      let finished = false;
      let connectedSignaled = false;
      // While the initial topics POST is in flight the reader pauses after
      // the greeting chunk, so queued frames only ever come from that one
      // chunk instead of accumulating without bound.
      let initialPending = false;
      let initialDone: Promise<void> | undefined;
      let resolveInitial: (() => void) | undefined;
      let queued: Array<{ id: string; numeric: bigint; event: "change" | "refetch"; payload: Record<string, unknown> }> = [];
      let reader: ReadableStreamDefaultReader<Uint8Array> | undefined;

      function fail() {
        if (finished || stream.signal.aborted) return;
        finished = true;
        void reader?.cancel().catch(() => {});
        stream.disconnected();
      }

      function unauthorized() {
        if (finished || stream.signal.aborted) return;
        finished = true;
        void reader?.cancel().catch(() => {});
        stream.unauthorized();
      }

      async function flush() {
        if (posting || finished || stream.signal.aborted || streamId === undefined) return;
        if (pending === undefined) return;
        if (sent !== undefined && sameTopics(pending, sent)) {
          pending = undefined;
          return;
        }
        const topics = pending;
        pending = undefined;
        posting = true;
        const isInitial = sent === undefined;
        let delivered = false;
        try {
          const token = options.csrfToken();
          const result = await client.POST("/api/v1/events/{stream_id}/topics", {
            params: { path: { stream_id: streamId } },
            body: { topics },
            ...(token ? { headers: { "X-CSRF-Token": token } } : {}),
            signal: stream.signal,
          });
          if (stream.signal.aborted || finished) return;
          if (result.error || !result.data) {
            if (result.response.status === 401) unauthorized();
            else fail();
            return;
          }
          if (!Array.isArray(result.data.topics) || !sameTopics(result.data.topics, topics)) {
            fail();
            return;
          }
          sent = topics;
          delivered = true;
          // Signal connected only once the initial topics POST is accepted, so
          // repeated POST failures keep the backoff instead of resetting it.
          if (!connectedSignaled) {
            connectedSignaled = true;
            const frames = queued;
            queued = [];
            stream.connected();
            for (const queuedFrame of frames) {
              if (queuedFrame.event === "change") {
                handleChange(queuedFrame.id, queuedFrame.numeric, queuedFrame.payload);
              } else {
                handleRefetch(queuedFrame.id, queuedFrame.numeric, queuedFrame.payload);
              }
              if (finished) break;
            }
          }
        } catch {
          if (!stream.signal.aborted) fail();
        } finally {
          posting = false;
          if (isInitial && initialPending) {
            initialPending = false;
            resolveInitial?.();
          }
        }
        if (delivered && pending !== undefined && sent !== undefined && !sameTopics(pending, sent)) void flush();
      }

      function handleStream(id: string, numeric: bigint, payload: Record<string, unknown>) {
        if (streamId !== undefined) return fail();
        if (!hasExactly(payload, ["stream_id"]) || typeof payload.stream_id !== "string" || !UUID.test(payload.stream_id)) {
          return fail();
        }
        streamId = payload.stream_id;
        seen = numeric;
        // Adopt the handshake baseline now, before the initial topics POST:
        // if the connection closes or the POST fails, the reconnect still
        // resumes from this position instead of starting at the head.
        stream.baseline(id);
        // A resume that starts anywhere other than the requested cursor has
        // lost continuity: drop the cached state and continue from the head.
        if (stream.lastEventId !== undefined && stream.lastEventId !== id) stream.gap(id);
        initialPending = true;
        initialDone = new Promise<void>((resolve) => {
          resolveInitial = resolve;
        });
        void flush();
      }

      function handleChange(id: string, numeric: bigint, payload: Record<string, unknown>) {
        if (streamId === undefined) return fail();
        if (
          !hasExactly(payload, ["resource_key", "kind", "sequence"]) ||
          payload.kind !== "account_changed" ||
          typeof payload.resource_key !== "string" ||
          !payload.resource_key.startsWith("account:") ||
          !UUID.test(payload.resource_key.slice("account:".length)) ||
          payload.sequence !== id
        ) {
          return fail();
        }
        if (seen !== undefined && numeric <= seen) return;
        seen = numeric;
        stream.event(id, ["account"], {
          resource_key: payload.resource_key,
          kind: "account_changed",
          sequence: id,
        });
      }

      function handleRefetch(id: string, numeric: bigint, payload: Record<string, unknown>) {
        if (streamId === undefined) return fail();
        if (!hasExactly(payload, ["reason"]) || payload.reason !== "cursor_expired") return fail();
        if (seen !== undefined && numeric <= seen) return;
        seen = numeric;
        stream.gap(id);
      }

      function processFrame(text: string) {
        if (finished || stream.signal.aborted) return;
        if (text.startsWith(":")) return;
        let id: string | undefined;
        let event: string | undefined;
        const dataLines: string[] = [];
        for (const line of text.split(/\r?\n/)) {
          if (line === "" || line.startsWith(":")) continue;
          const colon = line.indexOf(":");
          if (colon === -1) return fail();
          const field = line.slice(0, colon);
          let value = line.slice(colon + 1);
          if (value.startsWith(" ")) value = value.slice(1);
          if (field === "id") id = value;
          else if (field === "event") event = value;
          else if (field === "data") dataLines.push(value);
        }
        if (id === undefined || event === undefined || dataLines.length === 0) return fail();
        const numeric = parseSequence(id);
        if (numeric === undefined) return fail();
        let payload: unknown;
        try {
          payload = JSON.parse(dataLines.join("\n"));
        } catch {
          return fail();
        }
        if (!isRecord(payload)) return fail();
        if (event === "stream") handleStream(id, numeric, payload);
        else if (event === "change" || event === "refetch") {
          if (!connectedSignaled && streamId !== undefined) {
            queued.push({ id, numeric, event, payload });
          } else if (event === "change") handleChange(id, numeric, payload);
          else handleRefetch(id, numeric, payload);
        } else fail();
      }

      void (async () => {
        if (stream.signal.aborted) return;
        let response: Response;
        try {
          response = await fetchRequest(
            new Request(`${baseUrl}/api/v1/events`, {
              headers:
                stream.lastEventId === undefined
                  ? { Accept: "text/event-stream" }
                  : { Accept: "text/event-stream", "Last-Event-ID": stream.lastEventId },
              signal: stream.signal,
            }),
          );
        } catch {
          if (!stream.signal.aborted) fail();
          return;
        }
        if (stream.signal.aborted) return;
        if (response.status === 401) return unauthorized();
        if (!response.ok || !response.body) return fail();
        reader = response.body.getReader();
        const decoder = new TextDecoder();
        let buffer = "";
        const onAbort = () => {
          void reader?.cancel().catch(() => {});
        };
        stream.signal.addEventListener("abort", onAbort, { once: true });
        try {
          while (!stream.signal.aborted && !finished) {
            const next = await reader.read();
            if (next.done) break;
            buffer += decoder.decode(next.value, { stream: true });
            let taken: ReturnType<typeof takeFrame>;
            while ((taken = takeFrame(buffer)) !== undefined) {
              buffer = taken.rest;
              processFrame(taken.frame);
              if (finished || stream.signal.aborted) break;
            }
            // Do not read further chunks until the initial topics POST
            // settles, so frames cannot pile up behind a pending POST.
            if (!finished && !stream.signal.aborted && initialPending && initialDone) {
              await initialDone;
            }
          }
        } catch {
          if (!stream.signal.aborted) fail();
        } finally {
          stream.signal.removeEventListener("abort", onAbort);
        }
        if (!finished && !stream.signal.aborted) fail();
      })();

      return {
        setTopics(topics) {
          if (finished || stream.signal.aborted) return;
          pending = accountTopics(topics);
          if (streamId !== undefined) void flush();
        },
      };
    },
  };
}
