import { expect, test, type Page } from "@playwright/test";
import { withInstance } from "./fixtures/https-instance";

const dev = process.env.BRAID_HTTP_TEST_DEV === "1";

if (!dev) {
  test("HTTPS setup grants a browser session that can save instance addresses", async ({ browser }) => {
    await withInstance(async (origin, token) => {
      const context = await browser.newContext({ ignoreHTTPSErrors: true });
      try {
        const page = await context.newPage();
        expect((await page.goto(`${origin}/setup`))?.status()).toBe(200);
        const result = await page.evaluate(async token => {
          const claim = await fetch("/api/v1/setup/claim", {
            method: "POST", headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ token, username: "operator", password: crypto.randomUUID() }),
          });
          const proof = await fetch("/api/v1/auth/csrf");
          const settings = await fetch("/api/v1/admin/settings", {
            method: "PUT",
            headers: {
              "Content-Type": "application/json", "If-Match": '"0"',
              "X-CSRF-Token": proof.headers.get("x-csrf-token") ?? "",
            },
            body: JSON.stringify({ public_url: location.origin, ssh_host: location.hostname, ssh_port: 2222 }),
          });
          return [claim.status, proof.status, settings.status, (await fetch("/setup")).status];
        }, token);
        expect(result).toEqual([200, 200, 200, 404]);
        const session = (await context.cookies()).find(cookie => cookie.name === "__Host-braid_session");
        expect(session?.secure && session.httpOnly && session.sameSite === "Lax").toBe(true);
      } finally {
        await context.close();
      }
    });
  });
}

declare global {
  interface Window {
    violations: Array<{ directive: string; blocked: string; disposition: string }>;
  }
}

async function observeViolations(page: Page) {
  await page.addInitScript(() => {
    window.violations = [];
    document.addEventListener("securitypolicyviolation", (event) => {
      window.violations.push({
        directive: event.effectiveDirective,
        blocked: event.blockedURI,
        disposition: event.disposition,
      });
    });
  });
}

test("[WA-11] the browser reports enforced inline-script and eval violations", async ({ page }) => {
  await observeViolations(page);
  // Replace the body only. The real origin supplies the security policy, and
  // neither of these intercepted URLs is registered by the server for testing.
  await page.route("**/csp-fixture", async (route) => {
    const response = await route.fetch();
    expect(response.status()).toBe(200);
    const headers = response.headers();
    delete headers["content-length"];
    await route.fulfill({
      response,
      headers,
      body: `<!doctype html>
        <title>CSP fixture</title>
        <script>document.documentElement.dataset.inlineRan = "yes";</script>
        <script src="/csp-fixture.js" defer></script>`,
    });
  });
  await page.route("**/csp-fixture.js", (route) => route.fulfill({
    contentType: "text/javascript",
    body: `document.documentElement.dataset.externalRan = "yes";
      document.documentElement.dataset.evalRan = eval('"yes"');`,
  }));

  await page.goto("/csp-fixture");
  const root = page.locator("html");
  await expect(root).toHaveAttribute("data-external-ran", "yes");
  await expect.poll(() => page.evaluate(() => window.violations)).toEqual(
    expect.arrayContaining([
      { directive: "script-src-elem", blocked: "inline", disposition: "enforce" },
      { directive: "script-src", blocked: "eval", disposition: "enforce" },
    ]),
  );
  await expect(root).not.toHaveAttribute("data-inline-ran", "yes");
  await expect(root).not.toHaveAttribute("data-eval-ran", "yes");
});

test("[WA-11] current command and shortcut inputs handle markup as text", async ({ page }) => {
  await observeViolations(page);
  const payload = '<b data-wa11-probe>markup sample</b>';
  await page.goto("/inbox");
  await expect(page.getByRole("heading", { name: "You're all caught up" })).toBeVisible();

  await page.getByRole("button", { name: "Command menu" }).click();
  const commandSearch = page.getByRole("combobox", { name: "Search commands" });
  await commandSearch.fill(payload);
  await expect(commandSearch).toHaveValue(payload);
  await expect(page.getByText("No matching commands")).toBeVisible();
  await expect(page.locator("[data-wa11-probe]")).toHaveCount(0);
  await page.getByRole("button", { name: "Close command menu" }).click();
  await expect(commandSearch).toHaveCount(0);

  await page.getByRole("button", { name: "Keyboard shortcuts" }).click();
  const shortcutFilter = page.getByRole("textbox", { name: "Filter shortcuts" });
  await shortcutFilter.fill(payload);
  await expect(shortcutFilter).toHaveValue(payload);
  await expect(page.getByText("No matching shortcuts")).toBeVisible();
  await expect(page.locator("[data-wa11-probe]")).toHaveCount(0);
  const violations = await page.evaluate(() => window.violations);
  // Vite still tries its direct HMR fallback from the browser even with
  // the dev WebSocket server disabled. The proxy must not allow it.
  expect(violations.filter(({ directive, blocked }) => !(
    dev && directive === "connect-src" && blocked.startsWith("ws://127.0.0.1:5173/")
  ))).toEqual([]);
});

test("the app shell, modules and API use distinct cache and routing rules", async ({ page, request }) => {
  const module = page.waitForResponse((response) => {
    const path = new URL(response.url()).pathname;
    return dev ? path === "/src/app.tsx" : /^\/assets\/index-.+\.js$/.test(path);
  });
  const shell = await page.goto("/inbox");
  expect(shell?.status()).toBe(200);
  expect(shell?.headers()["cache-control"]).toBe("no-store");
  const asset = await module;
  expect(asset.status()).toBe(200);
  expect(asset.headers()["cache-control"]).toBe(dev ? "no-store" : "public, max-age=31536000, immutable");
  expect(asset.headers()["content-security-policy"]).toBe(shell?.headers()["content-security-policy"]);

  for (const path of ["/healthz", "/readyz"]) {
    const probe = await request.get(path);
    expect(probe.status()).toBe(200);
    expect(await probe.json()).toEqual({ ok: true });
    expect(probe.headers()["content-security-policy"]).toBe(shell?.headers()["content-security-policy"]);
  }
  for (const path of ["/api/v1/not-registered", "/-/content/not-registered", "/%72eadyz"]) {
    const result = await request.get(path);
    expect(result.status()).toBe(404);
    expect(result.headers()["content-type"]).toBe("application/json");
    expect(result.headers()["content-security-policy"]).toBe(shell?.headers()["content-security-policy"]);
  }
  const events = await request.get("/api/v1/events");
  expect(events.status()).toBe(401);
  expect(await events.json()).toMatchObject({ code: "unauthenticated" });
  expect(events.headers()["content-security-policy"]).toBe(shell?.headers()["content-security-policy"]);
});
