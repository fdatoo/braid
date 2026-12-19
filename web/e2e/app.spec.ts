import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import { writeFile } from "node:fs/promises";

const inboxViewport = { width: 1440, height: 820 };

async function expectAccessible(page: Page, state = "page") {
  await page.evaluate(() => document.fonts.ready);
  const { passes, violations, incomplete } = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"])
    .analyze();
  const path = test.info().outputPath(`axe-${state}.json`);
  await writeFile(path, JSON.stringify({ passes: passes.map(({ id }) => id), violations, incomplete }, null, 2));
  await test.info().attach(`axe-${state}`, { path, contentType: "application/json" });
  expect(passes.length, "axe ran applicable rules").toBeGreaterThan(0);
  expect(violations, "WCAG A/AA violations").toEqual([]);
  expect(incomplete, "axe findings that require manual review").toEqual([]);
}

test("the empty Inbox is the landing page, without future feature controls", async ({ page }) => {
  await page.goto("/");

  const workspace = page.getByRole("navigation", { name: "Workspace" });
  const main = page.getByRole("main");
  await expect(workspace.getByRole("link")).toHaveCount(1);
  const inbox = workspace.getByRole("link", { name: "Inbox", exact: true });
  await expect(inbox).toHaveAttribute("aria-current", "page");
  await expect(main.getByRole("heading", { name: "Inbox", level: 1 })).toBeVisible();
  await expect(main.getByRole("heading", { name: "You're all caught up", level: 2 })).toBeVisible();
  await expect(main.getByRole("button")).toHaveCount(2);
  await expect(main.getByRole("button", { name: "Command menu" })).toBeVisible();
  await expect(main.getByRole("button", { name: "Keyboard shortcuts" })).toBeVisible();
  await expect(main.getByRole("link")).toHaveCount(0);
  await expect(main.getByRole("radiogroup")).toHaveCount(0);
  await expect(page.locator('[data-slot="preferences"]')).toHaveCount(1);
  await expect(page.locator('[data-slot="toast-region"]')).toHaveCount(1);
});

test("the Inbox shell fills the canvas viewport without scrolling", async ({ page }) => {
  await page.setViewportSize(inboxViewport);
  await page.goto("/");
  await expect(page.getByRole("heading", { name: "You're all caught up" })).toBeVisible();
  await page.evaluate(() => document.fonts.ready);

  expect(await page.locator(".b-shell").boundingBox()).toEqual({ x: 0, y: 0, ...inboxViewport });
  expect(await page.evaluate(() => ({
    width: document.documentElement.scrollWidth,
    height: document.documentElement.scrollHeight,
  }))).toEqual(inboxViewport);
});

test("Tab reaches the sidebar and header; shortcuts trap and restore focus", async ({ page }) => {
  await page.goto("/");

  const inbox = page.getByRole("link", { name: "Inbox", exact: true });
  await expect(inbox).toBeVisible();
  await page.keyboard.press("Tab");
  await expect(inbox).toBeFocused();
  await expect(inbox).toHaveCSS("outline-style", "solid");
  await expect(inbox).toHaveCSS("outline-width", "2px");

  const trigger = page.getByRole("button", { name: "Keyboard shortcuts" });
  await page.keyboard.press("Tab");
  await expect(page.getByRole("button", { name: "Command menu" })).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(trigger).toBeFocused();
  await expect(trigger).toHaveCSS("outline-style", "solid");
  await expect(trigger).toHaveCSS("outline-width", "2px");
  await page.keyboard.press("Enter");

  const dialog = page.getByRole("dialog", { name: "Keyboard shortcuts" });
  await expect(dialog).toBeVisible();
  await expect(dialog).toBeInViewport({ ratio: 1 });
  await expect(dialog).toHaveAttribute("aria-modal", "true");
  const filter = dialog.getByRole("textbox", { name: "Filter shortcuts" });
  const close = dialog.getByRole("button", { name: "Close keyboard shortcuts" });
  const toggle = dialog.getByRole("checkbox", { name: "Single-key shortcuts" });
  await expect(filter).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(close).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(toggle).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(filter).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  await expect(trigger).toBeFocused();
});

test("the question-mark shortcut can be turned off on this device", async ({ page }) => {
  await page.goto("/");

  const dialog = page.getByRole("dialog", { name: "Keyboard shortcuts" });
  const trigger = page.getByRole("button", { name: "Keyboard shortcuts" });
  await expect(trigger).toHaveAttribute("aria-keyshortcuts", "?");
  await page.keyboard.press("Shift+Slash");
  await expect(dialog).toBeVisible();
  await expect(
    dialog.getByRole("region", { name: "Everywhere" }).getByText("Keyboard shortcuts", { exact: true }),
  ).toBeVisible();

  const toggle = dialog.getByRole("checkbox", { name: "Single-key shortcuts" });
  await toggle.press("Space");
  await expect(toggle).not.toBeChecked();
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  await page.reload();
  await expect(trigger).not.toHaveAttribute("aria-keyshortcuts", "?");
  await expect(trigger.locator("kbd")).toHaveCount(0);
  await page.keyboard.press("Shift+Slash");
  await expect(dialog).toHaveCount(0);

  await page.keyboard.press("ControlOrMeta+k");
  const palette = page.getByRole("dialog", { name: "Command menu" });
  await palette.getByRole("combobox", { name: "Search commands" }).fill("keyboard shortcuts");
  const help = palette.getByRole("option", { name: "Keyboard shortcuts" });
  await expect(help).toBeVisible();
  await expect(help.locator("kbd")).toHaveCount(0);
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect(dialog).toBeVisible();
  await expect(toggle).not.toBeChecked();
  await toggle.press("Space");
  await expect(toggle).toBeChecked();
  await page.keyboard.press("Escape");
  await expect(trigger).toHaveAttribute("aria-keyshortcuts", "?");
  await page.keyboard.press("Shift+Slash");
  await expect(dialog).toBeVisible();
});

test("the shell opens the command palette and runs a command by keyboard", async ({ page }) => {
  await page.goto("/");
  const trigger = page.getByRole("button", { name: "Command menu" });
  await expect(trigger.locator("kbd")).toHaveText(/Ctrl\+K|⌘K/);
  await trigger.press("Enter");
  const palette = page.getByRole("dialog", { name: "Command menu" });
  const search = palette.getByRole("combobox", { name: "Search commands" });
  await expect(search).toBeFocused();
  await search.fill("no matching command");
  await expect(palette.getByText("No matching commands")).toBeVisible();
  await search.fill("keyboard shortcuts");
  const help = palette.getByRole("option", { name: "Keyboard shortcuts" });
  await expect(help.locator("kbd")).toHaveText(/\?/);
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  const dialog = page.getByRole("dialog", { name: "Keyboard shortcuts" });
  await expect(dialog.getByRole("textbox", { name: "Filter shortcuts" })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  await expect(trigger).toBeFocused();
});

test("theme follows the browser until the device has a saved choice", async ({ page }) => {
  await page.emulateMedia({ colorScheme: "light" });
  await page.goto("/");

  const shell = page.getByRole("main");
  await expect(shell).toHaveCSS("color-scheme", "light");
  await page.emulateMedia({ colorScheme: "dark" });
  await expect(shell).toHaveCSS("color-scheme", "dark");

  await page.evaluate(() => localStorage.setItem("braid.theme", "light"));
  await page.reload();
  await expect(shell).toHaveCSS("color-scheme", "light");
  await expect(page.getByRole("heading", { name: "Inbox" })).toHaveCSS(
    "font-family", /Atkinson Hyperlegible Next/,
  );
});

test("Inbox navigation stays in the shell and supports browser history", async ({ page }) => {
  await page.goto("/braid/queue?batch=14");
  const title = page.getByRole("heading", { level: 1 });
  await expect(title).toHaveText("Merge queue");
  const inbox = page.getByRole("link", { name: "Inbox", exact: true });
  await expect(inbox).not.toHaveAttribute("aria-current", "page");

  // A client-side transition leaves the existing sidebar node and focus intact.
  const prior = await inbox.elementHandle();
  await inbox.press("Enter");
  await expect(page).toHaveURL("/inbox");
  await expect(title).toHaveText("Inbox");
  await expect(inbox).toBeFocused();
  expect(await prior!.evaluate((element) => element.isConnected)).toBe(true);
  await expect(inbox).toHaveAttribute("aria-current", "page");

  await page.goBack();
  await expect(page).toHaveURL("/braid/queue?batch=14");
  await expect(title).toHaveText("Merge queue");
});

for (const singleKeys of [true, false]) {
  test(`Inbox navigation from the command palette with single keys ${singleKeys ? "on" : "off"}`, async ({ page }) => {
    const from = "/braid/queue?batch=14";
    await page.goto(from);
    const title = page.getByRole("heading", { level: 1 });
    await expect(title).toHaveText("Merge queue");
    const inbox = page.getByRole("link", { name: "Inbox", exact: true });

    if (!singleKeys) {
      await page.getByRole("button", { name: "Keyboard shortcuts" }).click();
      const dialog = page.getByRole("dialog", { name: "Keyboard shortcuts" });
      const toggle = dialog.getByRole("checkbox", { name: "Single-key shortcuts" });
      await expect(dialog.getByText("Go to Inbox")).toBeVisible();
      await toggle.press("Space");
      await expect(dialog.getByText("Go to Inbox")).toHaveCount(0);
      await page.keyboard.press("Escape");
      await expect(dialog).toHaveCount(0);
      await page.reload();
      await expect(title).toHaveText("Merge queue");
    }

    await inbox.focus();
    const prior = await inbox.elementHandle();
    await page.keyboard.press("g");
    await expect(page).toHaveURL(from);
    await page.keyboard.press("i");
    if (singleKeys) {
      await expect(page).toHaveURL("/inbox");
      await expect(title).toHaveText("Inbox");
      await expect(inbox).toBeFocused();
      await page.goBack();
      await expect(title).toHaveText("Merge queue");
    } else {
      await expect(page).toHaveURL(from);
      await expect(title).toHaveText("Merge queue");
    }

    await page.keyboard.press("ControlOrMeta+k");
    const palette = page.getByRole("dialog", { name: "Command menu" });
    const search = palette.getByRole("combobox", { name: "Search commands" });
    await expect(search).toBeFocused();
    await search.fill("inbox");
    const command = palette.getByRole("option", { name: "Go to Inbox" });
    if (singleKeys) await expect(command.locator("kbd")).toHaveText([/G/, /I/]);
    else await expect(command.locator("kbd")).toHaveCount(0);
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("Enter");
    await expect(page).toHaveURL("/inbox");
    await expect(title).toHaveText("Inbox");
    await expect(palette).toHaveCount(0);
    await expect(inbox).toHaveAttribute("aria-current", "page");
    expect(await prior!.evaluate((element) => element.isConnected)).toBe(true);
  });
}

test.describe("Inbox and command dialogs accessibility", () => {
  test.use({ reducedMotion: "reduce" });

  const cases = [
    { url: "/", colorScheme: "dark", viewport: inboxViewport },
    { url: "/", colorScheme: "light", viewport: inboxViewport },
    { url: "/inbox", colorScheme: "light", viewport: inboxViewport },
    { url: "/", colorScheme: "light", viewport: { width: 320, height: 568 } },
  ] as const;

  for (const { url, colorScheme, viewport } of cases) {
    test(`${url} in ${colorScheme} mode at ${viewport.width}px passes axe`, async ({ page }) => {
      await page.emulateMedia({ colorScheme });
      await page.setViewportSize(viewport);
      await page.goto(url);
      await expect(page.getByRole("heading", { name: "You're all caught up" })).toBeVisible();
      await expect(page.getByRole("main")).toHaveCSS("color-scheme", colorScheme);
      await test.step("Scan empty Inbox", () => expectAccessible(page, "inbox"));

      await page.getByRole("button", { name: "Command menu" }).click();
      const palette = page.getByRole("dialog", { name: "Command menu" });
      await expect(palette.getByRole("combobox", { name: "Search commands" })).toBeFocused();
      await expect(palette).toBeInViewport({ ratio: 1 });
      await test.step("Scan open command palette", () => expectAccessible(page, "command-palette"));
      await page.keyboard.press("Escape");
      await expect(palette).toHaveCount(0);

      await page.getByRole("button", { name: "Keyboard shortcuts" }).click();
      const dialog = page.getByRole("dialog", { name: "Keyboard shortcuts" });
      const toggle = dialog.getByRole("checkbox", { name: "Single-key shortcuts" });
      await expect(dialog).toBeInViewport({ ratio: 1 });
      await expect(toggle).toBeChecked();
      const bindings = dialog.getByRole("region", { name: "Everywhere" });
      await expect(bindings.getByText("Keyboard shortcuts", { exact: true })).toBeVisible();
      await test.step("Scan open dialog with shortcuts enabled", () => expectAccessible(page, "shortcuts-on"));

      await toggle.press("Space");
      await expect(toggle).not.toBeChecked();
      await page.reload();
      await page.getByRole("button", { name: "Keyboard shortcuts" }).click();
      await expect(toggle).not.toBeChecked();
      await expect(bindings.getByText("Keyboard shortcuts", { exact: true })).toHaveCount(0);
      await test.step("Scan open dialog with saved single-key setting off", () => expectAccessible(page, "shortcuts-off"));
    });
  }
});

const stubs = [
  ["/search?q=tree", "Search"],
  ["/braid", "Repository"],
  ["/braid/tree/main", "Code"],
  ["/braid/tree/main/crates/braid", "Code"],
  ["/braid/blob/main/crates/braid/lib.rs", "File"],
  ["/braid/commits/main", "Commits"],
  ["/braid/commit/dd811c3", "Commit"],
  ["/braid/branches", "Branches"],
  ["/braid/releases", "Releases"],
  ["/new", "New repository"],
  ["/braid/issues", "Issues"],
  ["/braid/issues/17", "Issue"],
  ["/braid/pulls", "Pull requests"],
  ["/braid/pulls/12", "Pull request"],
  ["/braid/pulls/12/files", "Changed files"],
  ["/braid/pulls/12/conflicts", "Resolve conflicts"],
  ["/braid/compare/main...topic", "New pull request"],
  ["/braid/queue?batch=12", "Merge queue"],
  ["/braid/sessions", "Sessions"],
  ["/braid/sessions/7", "Session"],
  ["/braid/pipelines", "Pipelines"],
  ["/braid/pipelines/7", "Pipeline run"],
  ["/braid/settings", "Repository settings"],
  ["/braid/settings/general", "Repository settings"],
  ["/settings", "Account settings"],
  ["/settings/profile", "Account settings"],
  ["/login", "Sign in"],
  ["/login/2fa", "Two-factor authentication"],
  ["/login/device", "Approve device"],
  ["/setup", "First-run setup"],
  ["/braid/pulls/12/unknown", "Page not found"],
  ["/braid/compare/main-without-head", "Page not found"],
];

for (const [url, title] of stubs) {
  test(`${url} has a named placeholder in the shell`, async ({ page }) => {
    await page.goto(url);
    await expect(page.getByRole("navigation", { name: "Workspace" })).toBeVisible();
    const main = page.getByRole("main");
    await expect(main.getByRole("heading", { level: 1, name: title, exact: true })).toBeVisible();
    await expect(main.getByRole("heading")).toHaveCount(1);
    await expect(main.getByRole("button")).toHaveCount(2);
    await expect(main.getByRole("link")).toHaveCount(0);
    await expect(main.locator("form")).toHaveCount(0);
    await expect(page).toHaveTitle(`${title} | Braid`);
    await test.step("Scan placeholder and shell", () => expectAccessible(page));
  });
}
