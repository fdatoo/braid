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

test("draft summary is zero for an account with no drafts", async ({ page }) => {
  await page.goto("/");
  const summary = await page.evaluate(async (path) => {
    const { createDataLayer } = await import(path) as typeof import("../src/data");
    const data = createDataLayer({ accountId: "alice" });
    try {
      return await data.drafts.summary();
    } finally {
      data.dispose();
    }
  }, modulePath);
  expect(summary).toEqual({ comment: 0, review: 0, issue: 0, pull: 0 });
});

test("draft summary counts subjects by kind for one account only", async ({ page }) => {
  await page.goto("/");
  await page.evaluate(async (path) => {
    const { createDataLayer } = await import(path) as typeof import("../src/data");
    const alice = createDataLayer({ accountId: "alice" });
    try {
      await alice.drafts.subject<string>("comment", "repo-1", "issue-7").save("First");
      await alice.drafts.subject<string>("comment", "repo-1", "issue-7").save("Replacement");
      await alice.drafts.subject<string>("comment", "repo-1", "issue-8").save("Second comment");
      await alice.drafts.subject<string>("review", "repo-1", "issue-7").save("Review");
      await alice.drafts.subject<string>("issue", "repo-1", "issue-9").save("Issue");
      await alice.drafts.subject<string>("pull", "repo-1", "main", "topic").save("Pull");
      await alice.drafts.subject<string>("pull", "repo-1", "main", "other").save("Other pull");
    } finally {
      alice.dispose();
    }
    const alice2 = createDataLayer({ accountId: "alice2" });
    try {
      await alice2.drafts.subject<string>("comment", "repo-1", "issue-7").save("Alice2 comment");
      await alice2.drafts.subject<string>("review", "repo-1", "issue-7").save("Alice2 review");
    } finally {
      alice2.dispose();
    }
    const bob = createDataLayer({ accountId: "bob" });
    try {
      await bob.drafts.subject<string>("comment", "repo-1", "issue-7").save("Bob comment");
    } finally {
      bob.dispose();
    }
  }, modulePath);

  const summaries = await page.evaluate(async (path) => {
    const { createDataLayer } = await import(path) as typeof import("../src/data");
    async function read(accountId: string) {
      const data = createDataLayer({ accountId });
      try {
        return await data.drafts.summary();
      } finally {
        data.dispose();
      }
    }
    return {
      alice: await read("alice"),
      alice2: await read("alice2"),
      bob: await read("bob"),
    };
  }, modulePath);
  expect(summaries).toEqual({
    alice: { comment: 2, review: 1, issue: 1, pull: 2 },
    alice2: { comment: 1, review: 1, issue: 0, pull: 0 },
    bob: { comment: 1, review: 0, issue: 0, pull: 0 },
  });
});

test("draft summary counts multi-part and high Unicode subjects", async ({ page }) => {
  await page.goto("/");
  const summary = await page.evaluate(async (path) => {
    const { createDataLayer } = await import(path) as typeof import("../src/data");
    const data = createDataLayer({ accountId: "alice" });
    try {
      await data.drafts.subject<string>("comment", "repo-1", "issue-7", "line-1", "extra").save("Multi-part");
      await data.drafts.subject<string>("comment", "\uFFFF", "\u{10FFFF}").save("High Unicode");
      await data.drafts.subject<string>("review", "\uFFFF", "\u{10FFFF}").save("High Unicode review");
      await data.drafts.subject<string>("pull", "repo-1", "main", "topic", "\uFFFF").save("Multi-part pull");
      return await data.drafts.summary();
    } finally {
      data.dispose();
    }
  }, modulePath);
  expect(summary).toEqual({ comment: 2, review: 1, issue: 0, pull: 1 });
});

test("draft summary drops a draft after its submission clears it", async ({ page }) => {
  await page.goto("/");
  const outcome = await page.evaluate(async (path) => {
    const { createDataLayer } = await import(path) as typeof import("../src/data");
    const data = createDataLayer({ accountId: "alice" });
    try {
      const comment = data.drafts.subject<string>("comment", "repo-1", "issue-7");
      const saved = await comment.save("To submit");
      await data.drafts.subject<string>("comment", "repo-1", "issue-8").save("Kept");
      await data.drafts.subject<string>("review", "repo-1", "issue-7").save("Kept review");
      const before = await data.drafts.summary();
      const submitted = await comment.submit(saved, async (text) => `Accepted: ${text}`);
      const after = await data.drafts.summary();
      return { before, submitted, after };
    } finally {
      data.dispose();
    }
  }, modulePath);
  expect(outcome).toEqual({
    before: { comment: 2, review: 1, issue: 0, pull: 0 },
    submitted: { result: "Accepted: To submit", cleanup: "cleared" },
    after: { comment: 1, review: 1, issue: 0, pull: 0 },
  });
});

test("draft summary rejects after the account is disposed", async ({ page }) => {
  await page.goto("/");
  const outcome = await page.evaluate(async (path) => {
    const { createDataLayer } = await import(path) as typeof import("../src/data");
    const data = createDataLayer({ accountId: "alice" });
    await data.drafts.subject<string>("comment", "repo-1", "issue-7").save("Kept");
    data.dispose();
    try {
      await data.drafts.summary();
      return "resolved";
    } catch (error) {
      return String(error);
    }
  }, modulePath);
  expect(outcome).toBe("SessionEndedError: This data layer no longer belongs to the signed-in account.");
});
