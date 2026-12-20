import { createMemo, createSignal, onCleanup, type Accessor } from "solid-js";
import { ApiFailure, type ApiClient } from "./api";

type KeyParts = readonly string[];
type Update<T> = (value: T) => T;

export type Resource<T, Key extends KeyParts> = {
  readonly load: (api: ApiClient, key: Readonly<Key>, signal: AbortSignal) => Promise<T>;
};

/** Define once at module scope. The definition and its key parts identify a cache entry. */
export function defineResource<T, Key extends KeyParts>(load: Resource<T, Key>["load"]): Resource<T, Key> {
  return { load };
}

type Snapshot<T> = { kind: "empty" } | { kind: "value"; value: T } | { kind: "error"; error: unknown };
type Overlay<T> = { update: Update<T>; confirmed: boolean };

class Entry<T> {
  // Reading a stale cached failure can reset it to Loading during a route read.
  private readonly version = createSignal(0, { ownedWrite: true });
  private snapshot: Snapshot<T> = { kind: "empty" };
  private loading?: PromiseWithResolvers<T>;
  private overlays: Overlay<T>[] = [];
  private flight?: AbortController;
  private readers = 0;
  private stale = true;
  private authBlocked = false;

  constructor(
    private readonly load: (signal: AbortSignal) => Promise<T>,
    private readonly activeGeneration: () => number | undefined,
  ) {}

  acquire() {
    this.readers++;
    if (this.stale && !this.flight) this.start();
    onCleanup(() => {
      // Keep the value for immediate back navigation, but updates can be
      // missed while the route has no live subscription.
      if (--this.readers === 0) this.stale = true;
    });
    return this;
  }

  read(): T | Promise<T> {
    this.version[0]();
    switch (this.snapshot.kind) {
      case "value":
        return this.overlays.reduce((value, overlay) => overlay.update(value), this.snapshot.value);
      case "error":
        throw this.snapshot.error;
      case "empty":
        if (!this.loading) {
          this.loading = Promise.withResolvers<T>();
          // An initial read can be abandoned before Solid observes its promise.
          void this.loading.promise.catch(() => {});
        }
        return this.loading.promise;
    }
  }

  invalidate() {
    this.stale = true;
    this.cancel();
    if (this.readers) this.start();
  }

  retryAuth() {
    if (!this.authBlocked) return;
    this.authBlocked = false;
    this.invalidate();
  }

  patch(update: Update<T>) {
    if (this.snapshot.kind !== "value") {
      this.invalidate();
      return;
    }
    this.snapshot = { kind: "value", value: update(this.snapshot.value) };
    this.changed();
    // A thin invalidation can cover fields this patch didn't touch. Refresh
    // them, but never allow a request started before the patch to overwrite it.
    if (this.stale) this.invalidate();
  }

  begin(update: Update<T>) {
    if (this.snapshot.kind !== "value") throw new Error("An optimistic edit requires loaded data.");
    const overlay = { update, confirmed: false };
    this.overlays.push(overlay);
    this.changed();
    return (confirmed: boolean) => {
      if (!this.overlays.includes(overlay)) return;
      if (confirmed) {
        // Keep this edit visible until an authoritative read started after
        // confirmation returns. The server determines the final write order.
        overlay.confirmed = true;
        this.invalidate();
      } else {
        this.overlays = this.overlays.filter((current) => current !== overlay);
        this.changed();
      }
    };
  }

  dispose(reason: unknown) {
    this.cancel();
    this.snapshot = { kind: "error", error: reason };
    this.overlays = [];
    this.loading?.reject(reason);
    this.loading = undefined;
    this.changed();
  }

  private changed() {
    this.version[1]((value) => value + 1);
  }

  private cancel() {
    this.flight?.abort();
    this.flight = undefined;
  }

  private start() {
    const flight = new AbortController();
    const generation = this.activeGeneration();
    this.flight = flight;
    if (this.snapshot.kind === "error") {
      this.snapshot = { kind: "empty" };
      this.changed();
    }
    void Promise.resolve().then(() => {
      flight.signal.throwIfAborted();
      return this.load(flight.signal);
    }).then((value) => {
      if (this.flight !== flight) return;
      this.flight = undefined;
      this.stale = this.readers === 0;
      this.snapshot = { kind: "value", value };
      this.overlays = this.overlays.filter((overlay) => !overlay.confirmed);
      this.loading?.resolve(value);
      this.loading = undefined;
      this.changed();
    }, (error: unknown) => {
      if (this.flight !== flight) return;
      this.flight = undefined;
      // After a failed replay keep displaying the current value (or the
      // initial Loading fallback) until another explicit sign-in.
      if (error instanceof ApiFailure && error.status === 401) {
        this.authBlocked = true;
        // Parsing the last 401 can finish after sign-in has already resumed.
        const current = this.activeGeneration();
        if (current !== undefined && current !== generation) this.retryAuth();
        return;
      }
      if (this.snapshot.kind === "value" && !(error instanceof ApiFailure && (error.status === 403 || error.status === 404))) {
        // A transient background refresh failure keeps the loaded value and
        // any outstanding optimistic overlays. Definitive 403 and 404
        // responses, and a load with no value to show, fall through to the
        // error state below.
        this.stale = true;
        return;
      }
      this.snapshot = { kind: "error", error };
      this.overlays = [];
      this.loading?.reject(error);
      this.loading = undefined;
      this.changed();
    });
  }
}

export function createCache(
  api: ApiClient,
  lifetime: AbortSignal,
  ended: Accessor<boolean>,
  activeGeneration: () => number | undefined,
  reportEditFailure: (error: unknown) => void,
) {
  const entries = new Map<object, Map<string, Entry<unknown>>>();

  function entryFor<T, Key extends KeyParts>(resource: Resource<T, Key>, key: Key): Entry<T> {
    lifetime.throwIfAborted();
    let byKey = entries.get(resource);
    if (!byKey) entries.set(resource, byKey = new Map());
    const id = JSON.stringify(key);
    // Only this Resource definition can insert values into its namespace.
    let entry = byKey.get(id) as Entry<T> | undefined;
    if (!entry) {
      // Callers can reuse their route's parameter array without mutating a key.
      const args = Object.freeze([...key]) as Readonly<Key>;
      entry = new Entry((signal) => resource.load(api, args, signal), activeGeneration);
      byKey.set(id, entry as Entry<unknown>);
    }
    return entry;
  }

  lifetime.addEventListener("abort", () => {
    for (const byKey of entries.values()) {
      for (const entry of byKey.values()) entry.dispose(lifetime.reason);
    }
    entries.clear();
  }, { once: true });

  return {
    useResource<T, Key extends KeyParts>(resource: Resource<T, Key>, key: Accessor<NoInfer<Key>>): Accessor<T> {
      const entry = createMemo(() => entryFor(resource, key()).acquire());
      // Solid 2's async createMemo replaces createAsync and reads under <Loading>.
      const value = createMemo(() => entry().read());
      return () => {
        // Read revocation outside the async memo so its previous value cannot
        // survive an account switch while a transition is still pending.
        if (ended() || lifetime.aborted) lifetime.throwIfAborted();
        return value();
      };
    },
    invalidate<T, Key extends KeyParts>(resource: Resource<T, Key>, key: Key) {
      entryFor(resource, key).invalidate();
    },
    invalidateAll() {
      for (const byKey of entries.values()) {
        for (const entry of byKey.values()) entry.invalidate();
      }
    },
    retryAuth() {
      for (const byKey of entries.values()) {
        for (const entry of byKey.values()) entry.retryAuth();
      }
    },
    patch<T, Key extends KeyParts>(resource: Resource<T, Key>, key: Key, update: Update<T>) {
      entryFor(resource, key).patch(update);
    },
    /** Only for cheap, reversible edits. The send callback must reject on failure. */
    async optimistic<T, Key extends KeyParts, Result>(
      resource: Resource<T, Key>, key: Key, update: Update<T>, send: () => Promise<Result>,
    ): Promise<Result> {
      const finish = entryFor(resource, key).begin(update);
      try {
        const result = await send();
        lifetime.throwIfAborted();
        finish(true);
        return result;
      } catch (error) {
        finish(false);
        if (!lifetime.aborted) reportEditFailure(error);
        throw error;
      }
    },
  };
}
