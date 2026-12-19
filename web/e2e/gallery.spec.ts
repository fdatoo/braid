import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import { readdir, readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { createServer, type ViteDevServer } from "vite";

const sheets = [
  { path: "/_gallery", title: "Foundations", height: 2440 },
  { path: "/_gallery/foundations", title: "Foundations", height: 2440 },
  { path: "/_gallery/controls", title: "Controls", height: 1900 },
  { path: "/_gallery/overlays", title: "Overlays", height: 1640 },
  { path: "/_gallery/data", title: "Data display and feedback", height: 1620 },
  { path: "/_gallery/composites", title: "Braid composites", height: 1330 },
];

async function checkAccessibility(page: Page) {
  const { violations } = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "best-practice"])
    .analyze();
  expect(violations).toEqual([]);
}

test.describe("development gallery", () => {
  test.use({ reducedMotion: "reduce" });
  let server: ViteDevServer | undefined;
  let devURL: string;

  test.beforeAll(async () => {
    server = await createServer({
      root: fileURLToPath(new URL("..", import.meta.url)),
      server: { host: "127.0.0.1", port: 0 },
    });
    await server.listen();
    const address = server.httpServer?.address();
    if (!address || typeof address === "string") throw new Error("Gallery dev server did not bind TCP");
    devURL = `http://127.0.0.1:${address.port}`;
  });

  test.afterAll(async () => {
    await server?.close();
  });

  for (const sheet of sheets) {
    test(`${sheet.path} renders a named sheet with no axe violations`, async ({ page }) => {
      await page.setViewportSize({ width: 1440, height: sheet.height });
      await page.goto(`${devURL}${sheet.path}`);
      await expect(page.getByRole("heading", { level: 1, name: sheet.title })).toBeVisible();
      await expect(page.getByRole("navigation", { name: "Gallery sheets" }).getByRole("link")).toHaveCount(5);
      await expect(page.getByRole("navigation", { name: "Gallery sheets" }).locator('[aria-current="page"]')).toHaveCount(1);
      await checkAccessibility(page);
    });
  }

  test("gallery navigation links the sheets", async ({ page }) => {
    await page.goto(`${devURL}/_gallery`);
    const nav = page.getByRole("navigation", { name: "Gallery sheets" });
    await nav.getByRole("link", { name: "Controls" }).click();
    await expect(page).toHaveURL(`${devURL}/_gallery/controls`);
    await nav.getByRole("link", { name: "Foundations" }).click();
    await expect(page.getByRole("heading", { level: 1, name: "Foundations" })).toBeVisible();
  });

  test("controls demonstrate pending, invalid and mixed states", async ({ page }) => {
    await page.goto(`${devURL}/_gallery/controls`);
    const merge = page.getByRole("button", { name: "Merging" });
    await merge.click();
    await expect(merge).toHaveAttribute("aria-busy", "true");
    await page.getByRole("button", { name: "Finish merge" }).click();
    await expect(merge).not.toHaveAttribute("aria-busy", "true");
    await expect(page.getByRole("textbox", { name: "Repository name" }).and(page.locator('[aria-invalid="true"]')))
      .toHaveAccessibleDescription("braid already exists in jonas.");
    await expect(page.getByRole("checkbox", { name: "Select all" })).toHaveAttribute("aria-checked", "mixed");
  });

  test("pagination keeps the selected page in the URL", async ({ page }) => {
    await page.goto(`${devURL}/_gallery/controls`);
    const pagination = page.getByRole("navigation", { name: "Commits pages" });
    await pagination.getByRole("link", { name: "Older" }).click();
    await expect(page).toHaveURL(`${devURL}/_gallery/controls?page=3`);
    await expect(pagination.getByRole("link", { name: "Older" })).toHaveAttribute("href", "/_gallery/controls?page=4");
    const current = pagination.locator('[aria-current="page"]');
    await expect(current).toHaveCount(1);
    await expect(current).toHaveText("3");
    await page.reload();
    await expect(current).toHaveText("3");
  });

  test("X selects the highlighted row without deselecting the rest", async ({ page }) => {
    await page.goto(`${devURL}/_gallery/data`);
    const rows = page.getByRole("listbox", { name: "Recent work" });
    const selected = rows.getByRole("option", { name: "Restack stacked pull requests when the parent merges" });
    const next = rows.getByRole("option", { name: "Stream pipeline logs instead of polling" });
    await expect(selected).toHaveAttribute("aria-selected", "true");
    await rows.press("ArrowDown");
    await expect(next).toHaveAttribute("data-highlighted", "");
    await expect(next).toHaveAttribute("aria-selected", "false");
    await rows.press("x");
    await expect(next).toHaveAttribute("aria-selected", "true");
    await expect(selected).toHaveAttribute("aria-selected", "true");
  });

  test("opened dialog traps keyboard focus and restores it on Escape", async ({ page }) => {
    await page.goto(`${devURL}/_gallery/overlays`);
    const trigger = page.getByRole("button", { name: "New issue" });
    await trigger.press("Enter");
    const dialog = page.getByRole("dialog", { name: "New issue" });
    await expect(dialog).toBeVisible();
    await expect(dialog.getByRole("textbox", { name: "Title" })).toBeFocused();
    await dialog.getByRole("button", { name: "Create issue" }).focus();
    await page.keyboard.press("Tab");
    await expect(dialog.getByRole("button", { name: "Close" })).toBeFocused();
    await checkAccessibility(page);
    await page.keyboard.press("Escape");
    await expect(dialog).toBeHidden();
    await expect(trigger).toBeFocused();
  });

  test("each toast kind renders and can be cleared", async ({ page }) => {
    await page.goto(`${devURL}/_gallery/overlays`);
    for (const kind of ["default", "success", "error", "info", "warning", "loading"]) {
      await page.getByRole("button", { name: `Show ${kind} toast` }).click();
      const toast = page.locator(`[data-slot="toast"][data-type="${kind}"]`);
      await expect(toast).toBeVisible();
      await checkAccessibility(page);
      await page.getByRole("button", { name: "Clear toasts" }).click();
      await expect(toast).toBeHidden();
    }
  });
});

test("the production bundle does not contain or render the gallery", async ({ page }) => {
  const dist = new URL("../dist/", import.meta.url);
  const files = await readdir(dist, { recursive: true });
  // SPA fallback can return index.html with HTTP 200. Check emitted assets as
  // well as what the client renders so an unreferenced gallery chunk fails too.
  const assets = files.filter((file) => /\.(?:[cm]?js|css|html|map)$/.test(file));
  expect(assets.some((file) => file.endsWith(".js"))).toBe(true);
  for (const file of assets) {
    const asset = await readFile(new URL(file, dist), "utf8");
    expect(asset.includes("/_gallery"), `Gallery path found in ${file}`).toBe(false);
  }
  for (const { path, title } of sheets) {
    await page.goto(path);
    await expect(page.getByRole("heading", { level: 1, name: title, exact: true })).toHaveCount(0);
    await expect(page.getByRole("navigation", { name: "Gallery sheets" })).toHaveCount(0);
  }
});
