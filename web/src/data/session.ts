import { createSignal } from "solid-js";

export class SessionEndedError extends Error {
  constructor() {
    super("This data layer no longer belongs to the signed-in account.");
    this.name = "SessionEndedError";
  }
}

type RequestFetch = (request: Request) => Promise<Response>;
type Expiry = { ready: Promise<void>; resume: () => void };

export function createSession(accountId: string, fetchRequest: RequestFetch) {
  const lifetime = new AbortController();
  // Revocation also runs from the authenticated owner's cleanup.
  const [state, setState] = createSignal<"active" | "expired" | "ended">("active", { ownedWrite: true });
  const listeners = new Set<() => void>();
  let expiry: Expiry | undefined;
  let generation = 0;

  function change(next: ReturnType<typeof state>) {
    setState(next);
    for (const listener of listeners) listener();
  }

  function expire() {
    if (expiry || lifetime.signal.aborted) return;
    const { promise, resolve } = Promise.withResolvers<void>();
    expiry = { ready: promise, resume: resolve };
    change("expired");
  }

  function end() {
    if (lifetime.signal.aborted) return;
    lifetime.abort(new SessionEndedError());
    expiry?.resume();
    expiry = undefined;
    change("ended");
    listeners.clear();
  }

  async function wait(signal: AbortSignal) {
    while (expiry) {
      const current = expiry;
      signal.throwIfAborted();
      let abort!: () => void;
      const stopped = new Promise<never>((_, reject) => {
        abort = () => reject(signal.reason);
        signal.addEventListener("abort", abort, { once: true });
      });
      try {
        await Promise.race([current.ready, stopped]);
      } finally {
        signal.removeEventListener("abort", abort);
      }
    }
    signal.throwIfAborted();
  }

  async function send(request: Request, signal: AbortSignal) {
    signal.throwIfAborted();
    const sentUnder = generation;
    const response = await fetchRequest(request);
    if (signal.aborted) {
      void response.body?.cancel().catch(() => {});
      signal.throwIfAborted();
    }
    if (response.status === 401 && sentUnder === generation) expire();
    return response;
  }

  async function fetch(request: Request): Promise<Response> {
    const signal = AbortSignal.any([request.signal, lifetime.signal]);
    signal.throwIfAborted();
    const captured = new Request(request, { signal });
    if (!["GET", "HEAD", "OPTIONS"].includes(captured.method) && !captured.headers.has("Idempotency-Key")) {
      captured.headers.set("Idempotency-Key", crypto.randomUUID());
    }

    // Calls made behind the sign-in gate get one attempt on the new credentials.
    // Capture the serialized request once, including its write preconditions.
    if (expiry) {
      await wait(signal);
      return send(captured, signal);
    }
    try {
      const response = await send(captured.clone(), signal);
      if (response.status !== 401) return response;
      void response.body?.cancel().catch(() => {});
      await wait(signal);
      return await send(captured, signal);
    } finally {
      if (!captured.bodyUsed) void captured.body?.cancel().catch(() => {});
    }
  }

  return {
    expired: () => state() === "expired",
    ended: () => state() === "ended",
    available: () => !expiry && !lifetime.signal.aborted,
    activeGeneration: () => !expiry && !lifetime.signal.aborted ? generation : undefined,
    signal: lifetime.signal,
    expire,
    end,
    fetch,
    watch(listener: () => void) {
      listeners.add(listener);
    },
    resume(verifiedAccountId: string) {
      if (verifiedAccountId !== accountId) {
        end();
        return false;
      }
      if (lifetime.signal.aborted) return false;
      generation++;
      if (expiry) {
        const previous = expiry;
        expiry = undefined;
        previous.resume();
        change("active");
      }
      return true;
    },
  };
}
