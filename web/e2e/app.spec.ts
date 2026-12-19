import { expect, test } from "@playwright/test";

test("the empty Inbox is the landing page, without future feature controls", async ({ page }) => {
  await page.goto("/");

  const workspace = page.getByRole("navigation", { name: "Workspace" });
  const main = page.getByRole("main");
  await expect(workspace.getByRole("link")).toHaveCount(1);
  const inbox = workspace.getByRole("link", { name: "Inbox", exact: true });
  await expect(inbox).toHaveAttribute("aria-current", "page");
  await expect(main.getByRole("heading", { name: "Inbox", level: 1 })).toBeVisible();
  await expect(main.getByRole("heading", { name: "You're all caught up", level: 2 })).toBeVisible();
  await expect(main.getByRole("button")).toHaveCount(1);
  await expect(main.getByRole("link")).toHaveCount(0);
  await expect(main.getByRole("radiogroup")).toHaveCount(0);
  await expect(page.locator('[data-slot="preferences"]')).toHaveCount(1);
  await expect(page.locator('[data-slot="toast-region"]')).toHaveCount(1);
});

test("the Inbox shell fills the canvas viewport without scrolling", async ({ page }) => {
  const viewport = { width: 1440, height: 820 };
  await page.setViewportSize(viewport);
  await page.goto("/");
  await expect(page.getByRole("heading", { name: "You're all caught up" })).toBeVisible();
  await page.evaluate(() => document.fonts.ready);

  expect(await page.locator(".b-shell").boundingBox()).toEqual({ x: 0, y: 0, ...viewport });
  expect(await page.evaluate(() => ({
    width: document.documentElement.scrollWidth,
    height: document.documentElement.scrollHeight,
  }))).toEqual(viewport);
});

test("Tab reaches the sidebar and header; shortcuts trap and restore focus", async ({ page }) => {
  await page.goto("/");

  const inbox = page.getByRole("link", { name: "Inbox", exact: true });
  await page.keyboard.press("Tab");
  await expect(inbox).toBeFocused();
  await expect(inbox).toHaveCSS("outline-style", "solid");
  await expect(inbox).toHaveCSS("outline-width", "2px");

  const trigger = page.getByRole("button", { name: "Keyboard shortcuts" });
  await page.keyboard.press("Tab");
  await expect(trigger).toBeFocused();
  await expect(trigger).toHaveCSS("outline-style", "solid");
  await expect(trigger).toHaveCSS("outline-width", "2px");
  await page.keyboard.press("Enter");

  const dialog = page.getByRole("dialog", { name: "Keyboard shortcuts" });
  await expect(dialog).toBeVisible();
  await expect(dialog).toBeInViewport({ ratio: 1 });
  await expect(dialog).toHaveAttribute("aria-modal", "true");
  const close = dialog.getByRole("button", { name: "Close" });
  const toggle = dialog.getByRole("checkbox", { name: "Single-key shortcuts" });
  await expect(close).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(toggle).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(close).toBeFocused();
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
  await expect(dialog.getByText("Open keyboard shortcuts")).toBeVisible();

  const toggle = dialog.getByRole("checkbox", { name: "Single-key shortcuts" });
  await toggle.press("Space");
  await expect(toggle).not.toBeChecked();
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  await page.reload();
  await expect(trigger).not.toHaveAttribute("aria-keyshortcuts", "?");
  await page.keyboard.press("Shift+Slash");
  await expect(dialog).toHaveCount(0);

  await trigger.press("Enter");
  await expect(toggle).not.toBeChecked();
  await toggle.press("Space");
  await expect(toggle).toBeChecked();
  await page.keyboard.press("Escape");
  await expect(trigger).toHaveAttribute("aria-keyshortcuts", "?");
  await page.keyboard.press("Shift+Slash");
  await expect(dialog).toBeVisible();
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
    await expect(main.getByRole("button")).toHaveCount(1);
    await expect(main.getByRole("link")).toHaveCount(0);
    await expect(main.locator("form")).toHaveCount(0);
    await expect(page).toHaveTitle(`${title} | Braid`);
  });
}
