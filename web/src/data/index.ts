import { createApiClient } from "../api/client";
import { toast } from "../components/ui/toast";
import { createCache } from "./cache";
import { createDrafts } from "./drafts";
import { createEvents, type EventTransport } from "./events";
import { createSession } from "./session";

export { apiData, ApiFailure, type ApiClient } from "./api";
export { createBrowserEventTransport, type BrowserEvent, type BrowserEventTransportOptions } from "./browser-events";
export { defineResource, type Resource } from "./cache";
export type { DraftKind, DraftSubmission, SavedDraft } from "./drafts";
export type { ConnectionState, EventStream, EventTransport } from "./events";
export { createPendingMutation } from "./pending";
export { CsrfUnavailableError, SessionEndedError } from "./session";

type DataOptions<Event> = {
  /** Stable user ID from the server, not a handle or unverified sign-in input. */
  accountId: string;
  transport?: EventTransport<Event>;
  baseUrl?: string;
  /** Live CSRF proof, read immediately before each unsafe same-origin send. */
  csrfToken?: () => string | undefined;
  fetch?: (request: Request) => Promise<Response>;
  indexedDB?: IDBFactory;
  reportEditFailure?: (error: unknown) => void;
};

/**
 * Keep one instance at the authenticated tab root. Use the unwrapped generated
 * client for sign-in itself. On sign-out or account switch, unmount the old
 * account's UI and dispose this instance before creating another.
 */
export function createDataLayer<Event = never>(options: DataOptions<Event>) {
  const session = createSession(options.accountId, options.fetch ?? ((request) => globalThis.fetch(request)), {
    csrfToken: options.csrfToken,
    baseUrl: options.baseUrl,
  });
  const api = createApiClient({ baseUrl: options.baseUrl ?? location.origin, fetch: session.fetch });
  const reportEditFailure = options.reportEditFailure ?? (() => {
    toast({ kind: "error", title: "Could not save change" });
  });
  const cache = createCache(api, session.signal, session.ended, session.activeGeneration, reportEditFailure);
  const events = createEvents(options.transport, session.available, session.expire, cache.invalidateAll);
  session.watch(events.sessionChanged);
  session.signal.addEventListener("abort", events.dispose, { once: true });
  events.sessionChanged();

  return {
    api,
    drafts: createDrafts(options.accountId, session.signal, options.indexedDB),
    sessionExpired: session.expired,
    /** Call only after sign-in (including 2FA) confirms the account on the server. */
    resumeSession(verifiedAccountId: string) {
      if (!session.resume(verifiedAccountId)) return false;
      cache.retryAuth();
      return true;
    },
    dispose: session.end,
    connectionState: events.connectionState,
    useTopic: events.useTopic,
    useResource: cache.useResource,
    patch: cache.patch,
    invalidate: cache.invalidate,
    optimistic: cache.optimistic,
  };
}
