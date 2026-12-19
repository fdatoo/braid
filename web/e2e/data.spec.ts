import { expect, test } from "@playwright/test";

const modulePath = "/src/data/index.ts";

test("IndexedDB drafts survive a reload and are scoped by account, kind and subject", async ({ page }) => {
  await page.goto("/");
  await page.evaluate(async (path) => {
    const { createDataLayer } = await import(path) as typeof import("../src/data");
    const data = createDataLayer({ accountId: "alice" });
    const draft = data.drafts.subject<{ text: string }>("comment", "repo-1", "issue-7");
    await draft.save({ text: "A draft with é" });
    data.dispose();
  }, modulePath);

  await page.reload();
  const stored = await page.evaluate(async (path) => {
    const { createDataLayer } = await import(path) as typeof import("../src/data");
    const alice = createDataLayer({ accountId: "alice" });
    const bob = createDataLayer({ accountId: "bob" });
    try {
      return {
        same: (await alice.drafts.subject<{ text: string }>("comment", "repo-1", "issue-7").restore())?.value,
        otherRepo: await alice.drafts.subject("comment", "repo-2", "issue-7").restore(),
        otherKind: await alice.drafts.subject("review", "repo-1", "issue-7").restore(),
        otherAccount: await bob.drafts.subject("comment", "repo-1", "issue-7").restore(),
      };
    } finally {
      alice.dispose();
      bob.dispose();
    }
  }, modulePath);
  expect(stored).toEqual({
    same: { text: "A draft with é" },
    otherRepo: undefined,
    otherKind: undefined,
    otherAccount: undefined,
  });
});

test("only a confirmed submission clears the submitted revision, not edits made in a second tab", async ({ page, context }) => {
  await page.goto("/");
  const other = await context.newPage();
  await other.goto("/");

  const rejected = await page.evaluate(async (path) => {
    const { createDataLayer } = await import(path) as typeof import("../src/data");
    const data = createDataLayer({ accountId: "alice" });
    const draft = data.drafts.subject<string>("pull", "repo-1", "main", "topic");
    const submitted = await draft.save("Originally typed");
    try {
      await draft.submit(submitted, async () => { throw new Error("Rejected by server"); });
    } catch (error) {
      if (String(error) !== "Error: Rejected by server") throw error;
      return await draft.restore();
    } finally {
      data.dispose();
    }
  }, modulePath);
  expect(rejected?.value).toBe("Originally typed");

  await other.evaluate(async (path) => {
    const { createDataLayer } = await import(path) as typeof import("../src/data");
    const data = createDataLayer({ accountId: "alice" });
    await data.drafts.subject<string>("pull", "repo-1", "main", "topic").save("A newer edit");
    data.dispose();
  }, modulePath);

  const accepted = await page.evaluate(async ({ path, old }) => {
    const { createDataLayer } = await import(path) as typeof import("../src/data");
    const data = createDataLayer({ accountId: "alice" });
    const draft = data.drafts.subject<string>("pull", "repo-1", "main", "topic");
    const first = await draft.submit(old!, async (text) => `Accepted: ${text}`);
    const newer = await draft.restore();
    const second = await draft.submit(newer!, async (text) => `Accepted: ${text}`);
    const remaining = await draft.restore();
    data.dispose();
    return { first, newer: newer?.value, second, remaining };
  }, { path: modulePath, old: rejected });
  expect(accepted).toEqual({
    first: { result: "Accepted: Originally typed", cleanup: "changed" },
    newer: "A newer edit",
    second: { result: "Accepted: A newer edit", cleanup: "cleared" },
    remaining: undefined,
  });
});
