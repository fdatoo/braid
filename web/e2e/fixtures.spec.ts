import { expect, test } from "@playwright/test";

test("the browser can call the fixture API on the app's origin", async ({ page }) => {
  await page.goto("/");
  const health = await page.evaluate(async () => {
    const response = await fetch("/healthz");
    return {
      status: response.status,
      requestId: response.headers.get("X-Request-Id"),
      body: await response.json(),
    };
  });
  expect(health.status).toBe(200);
  expect(health.requestId).toMatch(/^[0-9a-f-]{36}$/);
  expect(health.body).toEqual({ ok: true });
});
