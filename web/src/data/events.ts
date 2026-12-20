import { createEffect, createSignal, type Accessor } from "solid-js";

export type ConnectionState = "connected" | "reconnecting" | "offline";

export interface EventStream<Event> {
  signal: AbortSignal;
  lastEventId: string | undefined;
  topics: readonly string[];
  /** The handshake SSE ID. Adopt it as the tab cursor immediately, so a
      disconnect or POST failure before any event still reconnects from the
      handshake baseline. Does not change connection state or backoff. */
  baseline(id: string): void;
  /** The initial topics POST was accepted on this connection. */
  connected(): void;
  event(id: string, topics: readonly string[], event: Event): void;
  gap(resumeFrom?: string): void;
  disconnected(): void;
  unauthorized(): void;
}

/** Tab-wide, decoded event port. BRA-48 owns the SSE and topic POST wire formats. */
export interface EventTransport<Event> {
  /**
   * Open one stream and close it on abort. Callbacks run after open returns.
   * Deliver ordered, deduplicated events with the distinct topics they match
   * and the opaque SSE ID (not a resource offset). Report a gap if topic
   * changes or reconnect lose continuity.
   */
  open(stream: EventStream<Event>): {
    /** Replace topics on this stream. Report POST failures through the stream callbacks. */
    setTopics(topics: readonly string[]): void;
  };
}

type Listener<Event> = (event: Event) => void;
type Connection = {
  controller: AbortController;
  update?: ReturnType<EventTransport<unknown>["open"]>;
  topics: readonly string[];
};

export function createEvents<Event>(
  transport: EventTransport<Event> | undefined,
  available: () => boolean,
  expire: () => void,
  invalidateAll: () => void,
) {
  const subscriptions = new Map<string, Set<Listener<Event>>>();
  // The tab owner starts and stops the connection during setup and cleanup.
  const [connectionState, setConnectionState] = createSignal<ConnectionState>("offline", { ownedWrite: true });
  let connection: Connection | undefined;
  let retry: ReturnType<typeof setTimeout> | undefined;
  let failures = 0;
  let cursor: string | undefined;
  let disposed = false;
  let topicsScheduled = false;

  function stop() {
    clearTimeout(retry);
    retry = undefined;
    const previous = connection;
    connection = undefined;
    previous?.controller.abort();
    setConnectionState("offline");
  }

  function syncTopics() {
    const current = connection;
    if (!current?.update) return;
    const topics = [...subscriptions.keys()].sort();
    if (topics.length === current.topics.length && topics.every((topic, i) => topic === current.topics[i])) return;
    current.topics = topics;
    current.update.setTopics(topics);
  }

  function topicsChanged() {
    if (topicsScheduled) return;
    topicsScheduled = true;
    queueMicrotask(() => {
      topicsScheduled = false;
      syncTopics();
    });
  }

  function start() {
    if (!transport || disposed || !available() || navigator.onLine === false || connection || retry !== undefined) return;
    if (failures < 2) setConnectionState("reconnecting");
    const attempt: Connection = {
      controller: new AbortController(),
      topics: [...subscriptions.keys()].sort(),
    };
    connection = attempt;
    const current = () => connection === attempt && available();

    function disconnected() {
      if (!current()) return;
      stop();
      if (navigator.onLine === false) return;
      const delay = Math.min(250 * 2 ** failures++, 15_000);
      if (failures < 2) setConnectionState("reconnecting");
      retry = setTimeout(() => {
        retry = undefined;
        start();
      }, delay);
    }

    try {
      attempt.update = transport.open({
        signal: attempt.controller.signal,
        lastEventId: cursor,
        topics: attempt.topics,
        baseline(id) {
          if (!current()) return;
          cursor = id;
        },
        connected() {
          if (!current()) return;
          failures = 0;
          setConnectionState("connected");
          syncTopics();
        },
        event(id, topics, event) {
          if (!current()) return;
          cursor = id;
          for (const topic of topics) {
            for (const receive of subscriptions.get(topic) ?? []) {
              if (!current()) return;
              receive(event);
            }
          }
        },
        gap(resumeFrom) {
          if (!current()) return;
          cursor = resumeFrom;
          invalidateAll();
        },
        disconnected,
        unauthorized() {
          if (current()) expire();
        },
      });
    } catch {
      disconnected();
    }
  }

  function online() {
    if (retry !== undefined) {
      clearTimeout(retry);
      retry = undefined;
    }
    failures = 0;
    start();
  }

  if (transport) {
    window.addEventListener("online", online);
    window.addEventListener("offline", stop);
  }

  return {
    connectionState,
    sessionChanged() {
      if (available()) online();
      else stop();
    },
    useTopic(topic: Accessor<string>, receive: Listener<Event>) {
      createEffect(topic, (key) => {
        if (disposed) return;
        let listeners = subscriptions.get(key);
        if (!listeners) subscriptions.set(key, listeners = new Set());
        // Separate registrations even if two routes pass the same callback.
        const listener: Listener<Event> = (event) => receive(event);
        listeners.add(listener);
        topicsChanged();
        return () => {
          listeners.delete(listener);
          if (listeners.size === 0) subscriptions.delete(key);
          topicsChanged();
        };
      });
    },
    dispose() {
      disposed = true;
      stop();
      cursor = undefined;
      subscriptions.clear();
      if (transport) {
        window.removeEventListener("online", online);
        window.removeEventListener("offline", stop);
      }
    },
  };
}
