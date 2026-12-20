export type DraftKind = "comment" | "review" | "issue" | "pull";

export type SavedDraft<T> = Readonly<{ value: T; revision: string }>;
export type DraftSubmission<Result> =
  | { result: Result; cleanup: "cleared" | "changed" }
  | { result: Result; cleanup: "failed"; error: unknown };

const storeName = "drafts";

export function createDrafts(accountId: string, lifetime: AbortSignal, factory?: IDBFactory) {
  let opening: Promise<IDBDatabase> | undefined;

  function database() {
    lifetime.throwIfAborted();
    if (!opening) {
      opening = new Promise<IDBDatabase>((resolve, reject) => {
        const request = (factory ?? globalThis.indexedDB).open("braid-drafts", 1);
        request.onupgradeneeded = () => { request.result.createObjectStore(storeName); };
        request.onerror = () => reject(request.error);
        request.onsuccess = () => {
          const db = request.result;
          if (lifetime.aborted) {
            db.close();
            reject(lifetime.reason);
            return;
          }
          db.onversionchange = () => {
            db.close();
            opening = undefined;
          };
          resolve(db);
        };
      }).catch((error: unknown) => {
        opening = undefined;
        throw error;
      });
    }
    return opening;
  }

  lifetime.addEventListener("abort", () => {
    void opening?.then((db) => db.close(), () => {});
  }, { once: true });

  async function transaction<T>(
    mode: IDBTransactionMode,
    run: (store: IDBObjectStore, result: (value: T) => void) => void,
  ): Promise<T> {
    const db = await database();
    lifetime.throwIfAborted();
    const tx = db.transaction(storeName, mode);
    const cancel = () => {
      // An account switch may arrive after commit but before oncomplete.
      try { tx.abort(); } catch { /* Already finished. */ }
    };
    lifetime.addEventListener("abort", cancel, { once: true });
    try {
      const result = await new Promise<T>((resolve, reject) => {
        let output: T;
        tx.oncomplete = () => resolve(output);
        tx.onabort = () => reject(lifetime.aborted ? lifetime.reason : tx.error ?? new Error("Draft transaction aborted."));
        try {
          run(tx.objectStore(storeName), (value) => { output = value; });
        } catch (error) {
          cancel();
          reject(error);
        }
      });
      lifetime.throwIfAborted();
      return result;
    } finally {
      lifetime.removeEventListener("abort", cancel);
    }
  }

  return {
    /** Count stored subjects by kind without reading values. The array upper bound sorts after every string subject part, so each range matches one account and kind. */
    async summary(): Promise<Record<DraftKind, number>> {
      return transaction<Record<DraftKind, number>>("readonly", (store, result) => {
        const counts: Record<DraftKind, number> = { comment: 0, review: 0, issue: 0, pull: 0 };
        const kinds: readonly DraftKind[] = ["comment", "review", "issue", "pull"];
        let pending = kinds.length;
        for (const kind of kinds) {
          const count = store.count(IDBKeyRange.bound([accountId, kind], [accountId, kind, []], false, true));
          count.onsuccess = () => {
            counts[kind] = count.result;
            if (--pending === 0) result(counts);
          };
        }
      });
    },
    /** Subject parts must identify the form under its parent (for example, repo and issue). */
    subject<T>(kind: DraftKind, ...subject: [string, ...string[]]) {
      const key = [accountId, kind, ...subject];
      return {
        async save(value: T): Promise<SavedDraft<T>> {
          lifetime.throwIfAborted();
          const draft = { value: structuredClone(value), revision: crypto.randomUUID() };
          return transaction("readwrite", (store, result) => {
            store.put(draft, key);
            result(draft);
          });
        },
        restore(): Promise<SavedDraft<T> | undefined> {
          return transaction("readonly", (store, result) => {
            const read = store.get(key);
            read.onsuccess = () => result(read.result);
          });
        },
        /** send must resolve only on server success. A later edit is never cleared. */
        async submit<Result>(draft: SavedDraft<T>, send: (value: T) => Promise<Result>): Promise<DraftSubmission<Result>> {
          lifetime.throwIfAborted();
          const result = await send(draft.value);
          lifetime.throwIfAborted();
          try {
            const cleanup = await transaction<"cleared" | "changed">("readwrite", (store, done) => {
              const read = store.get(key);
              read.onsuccess = () => {
                const current: SavedDraft<T> | undefined = read.result;
                if (current?.revision !== draft.revision) {
                  done("changed");
                  return;
                }
                store.delete(key);
                done("cleared");
              };
            });
            return { result, cleanup };
          } catch (error) {
            lifetime.throwIfAborted();
            // The write succeeded. Don't report it as a failed submission.
            return { result, cleanup: "failed", error };
          }
        },
      };
    },
  };
}
