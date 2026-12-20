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
  /** Abort a topic POST that does not settle within this many milliseconds. */
  postTimeoutMs?: number;
}

const MAX_FRAME_CHARS = 16_384;
const MAX_QUEUED_FRAMES = 32;
const DEFAULT_POST_TIMEOUT_MS = 10_000;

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

function isValidChange(id: string, payload: Record<string, unknown>): boolean {
  if (!hasExactly(payload, ["resource_key", "kind", "sequence"])) return false;
  if (payload.kind !== "account_changed") return false;
  if (typeof payload.resource_key !== "string") return false;
  return (
    payload.resource_key.startsWith("account:") &&
    UUID.test(payload.resource_key.slice("account:".length)) &&
    payload.sequence === id
  );
}

function isValidRefetch(payload: Record<string, unknown>): boolean {
  return hasExactly(payload, ["reason"]) && payload.reason === "cursor_expired";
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
  if (typeof location !== "undefined" && new URL(baseUrl).origin !== location.origin) {
    throw new Error("Event subscriptions require the browser origin");
  }
  const fetchRequest =
    options.fetch ?? ((request: Request) => globalThis.fetch(request));
  const client = createApiClient({ baseUrl, fetch: fetchRequest, redirect: "manual" });

  return {
    open(stream: EventStream<BrowserEvent>) {
      let streamId: string | undefined;
      let seen: bigint | undefined;
      let pending: Array<"account"> | undefined = accountTopics(stream.topics);
      let sent: Array<"account"> | undefined;
      let posting = false;
      let finished = false;
      let connectedSignaled = false;
      let queued: Array<{ id: string; numeric: bigint; event: "change" | "refetch"; payload: Record<string, unknown> }> = [];
      // Once the pre-acceptance backlog exceeds the queue limit it collapses
      // to the highest valid sequence instead of disconnecting. The collapse
      // is only signaled as a gap when the initial topics POST is accepted.
      let coalesced: { id: string; numeric: bigint } | undefined;
      let reader: ReadableStreamDefaultReader<Uint8Array> | undefined;
      // The in-flight topics POST, so a disconnect can cancel it instead of
      // letting its late settlement reach the stream callbacks.
      let activePost: { controller: AbortController; reject: (error: Error) => void } | undefined;

      function abortActivePost() {
        if (!activePost) return;
        activePost.controller.abort();
        activePost.reject(new Error("topic POST cancelled"));
      }

      function fail() {
        if (finished || stream.signal.aborted) return;
        finished = true;
        abortActivePost();
        void reader?.cancel().catch(() => {});
        stream.disconnected();
      }

      function unauthorized() {
        if (finished || stream.signal.aborted) return;
        finished = true;
        abortActivePost();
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
        const token = options.csrfToken();
        if (!token) return unauthorized();
        const topics = pending;
        pending = undefined;
        posting = true;
        const controller = new AbortController();
        let rejectTimeout!: (error: Error) => void;
        const timeout = new Promise<never>((_resolve, reject) => {
          rejectTimeout = reject;
        });
        activePost = { controller, reject: rejectTimeout };
        const timer = setTimeout(() => {
          controller.abort();
          rejectTimeout(new Error("topic POST timed out"));
        }, options.postTimeoutMs ?? DEFAULT_POST_TIMEOUT_MS);
        const onAbort = () => {
          controller.abort();
          rejectTimeout(new Error("topic POST aborted"));
        };
        stream.signal.addEventListener("abort", onAbort, { once: true });
        let delivered = false;
        try {
          const result = await Promise.race([
            client.POST("/api/v1/events/{stream_id}/topics", {
              params: { path: { stream_id: streamId }, header: { "X-CSRF-Token": token } },
              body: { topics },
              signal: controller.signal,
            }),
            timeout,
          ]);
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
            const target = coalesced;
            coalesced = undefined;
            stream.connected();
            if (target) {
              // The backlog was collapsed while the POST was in flight, so
              // invalidate everything through the highest valid sequence
              // rather than replaying it frame by frame.
              seen = target.numeric;
              stream.gap(target.id);
            } else {
              for (const queuedFrame of frames) {
                if (queuedFrame.event === "change") {
                  handleChange(queuedFrame.id, queuedFrame.numeric, queuedFrame.payload);
                } else {
                  handleRefetch(queuedFrame.id, queuedFrame.numeric, queuedFrame.payload);
                }
                if (finished) break;
              }
            }
          }
        } catch {
          if (!finished && !stream.signal.aborted) fail();
        } finally {
          clearTimeout(timer);
          stream.signal.removeEventListener("abort", onAbort);
          if (activePost?.controller === controller) activePost = undefined;
          posting = false;
        }
        if (delivered && !finished && !stream.signal.aborted && pending !== undefined && sent !== undefined && !sameTopics(pending, sent)) void flush();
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
        void flush();
      }

      function handleChange(id: string, numeric: bigint, payload: Record<string, unknown>) {
        if (streamId === undefined) return fail();
        if (!isValidChange(id, payload)) return fail();
        const resourceKey = payload.resource_key;
        if (typeof resourceKey !== "string") return fail();
        if (seen !== undefined && numeric <= seen) return;
        seen = numeric;
        stream.event(id, ["account"], {
          resource_key: resourceKey,
          kind: "account_changed",
          sequence: id,
        });
      }

      function handleRefetch(id: string, numeric: bigint, payload: Record<string, unknown>) {
        if (streamId === undefined) return fail();
        if (!isValidRefetch(payload)) return fail();
        if (seen !== undefined && numeric <= seen) return;
        seen = numeric;
        stream.gap(id);
      }

      function processFrame(text: string) {
        if (finished || stream.signal.aborted) return;
        if (text.length > MAX_FRAME_CHARS) return fail();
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
          if (streamId === undefined) return fail();
          // Validate at ingest, before queueing or coalescing, so a
          // malformed frame still disconnects instead of becoming the
          // coalesced highest sequence.
          if (event === "change" ? !isValidChange(id, payload) : !isValidRefetch(payload)) return fail();
          if (!connectedSignaled) {
            // Stale or duplicate against the handshake baseline.
            if (seen !== undefined && numeric <= seen) return;
            if (coalesced) {
              if (numeric > coalesced.numeric) coalesced = { id, numeric };
              return;
            }
            if (queued.length >= MAX_QUEUED_FRAMES) {
              queued = [];
              coalesced = { id, numeric };
              return;
            }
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
              redirect: "manual",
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
            // Read boundaries are arbitrary. Decode bounded slices even when
            // the browser delivers an entire replay in one chunk.
            for (let offset = 0; offset < next.value.length; offset += MAX_FRAME_CHARS) {
              const slice = next.value.subarray(offset, offset + MAX_FRAME_CHARS);
              buffer += decoder.decode(slice, { stream: true });
              let taken: ReturnType<typeof takeFrame>;
              while ((taken = takeFrame(buffer)) !== undefined) {
                buffer = taken.rest;
                processFrame(taken.frame);
                if (finished || stream.signal.aborted) return;
              }
              // A partial delimiter may already follow a maximum-size frame.
              if (buffer.length > MAX_FRAME_CHARS + 3) return fail();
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
