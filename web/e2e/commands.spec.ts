import { expect, test } from "@playwright/test";
import { fileURLToPath } from "node:url";
import { createServer, searchForWorkspaceRoot, type ViteDevServer } from "vite";

let server: ViteDevServer;
let fixtureUrl: string;

test.beforeAll(async () => {
  // Exercise the real components in a browser before BRA-33 mounts them in
  // the shell. The fixture is deliberately not a production route.
  server = await createServer({
    server: {
      host: "127.0.0.1",
      port: 0,
      fs: { allow: [searchForWorkspaceRoot(process.cwd()), fileURLToPath(new URL("../../design/canvas", import.meta.url))] },
    },
  });
  await server.listen();
  fixtureUrl = new URL("/e2e/fixtures/commands.html", server.resolvedUrls!.local[0]).href;
});

test.afterAll(async () => {
  await server?.close();
});

test.beforeEach(async ({ page }) => {
  await page.goto(fixtureUrl);
});

test("commands run from the keyboard and the list keeps its selection and typeahead semantics", async ({ page }) => {
  const list = page.getByRole("listbox", { name: "Issues" });
  const second = list.getByRole("option", { name: "Second issue" });
  await list.focus();
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("x");
  await expect(second).toHaveAttribute("aria-selected", "true");
  await expect(list.getByRole("option", { name: "X-ray issue" })).toHaveAttribute("aria-selected", "false");
  await expect(list).toHaveAttribute("aria-activedescendant", (await second.getAttribute("id"))!);

  await page.keyboard.press("ControlOrMeta+k");
  const palette = page.getByRole("dialog", { name: "Command menu" });
  const search = palette.getByRole("combobox", { name: "Search commands" });
  await expect(search).toBeFocused();
  await search.fill("highlighted");
  const toggle = palette.getByRole("option", { name: /Toggle highlighted list item/ });
  await expect(toggle).toBeEnabled();
  await expect(toggle).toHaveCount(1);
  await page.keyboard.press("ArrowDown");
  await expect(search).toHaveAttribute("aria-activedescendant", (await toggle.getAttribute("id"))!);
  await page.keyboard.press("Enter");
  await expect(palette).toBeHidden();
  await expect(second).toHaveAttribute("aria-selected", "false");
  await expect(list).toBeFocused();
  await expect(page.getByRole("option", { name: "First pull request" })).toHaveAttribute("aria-selected", "false");

  await page.getByRole("button", { name: "Hide lists" }).click();
  await page.keyboard.press("ControlOrMeta+k");
  await search.fill("highlighted");
  await expect(palette.getByText("No matching commands")).toBeVisible();
});

test("sequences cancel on interruption and ignore focus in a text field or modal", async ({ page }) => {
  const visits = page.getByLabel("Queue visits");
  const draft = page.getByRole("textbox", { name: "Draft" });
  const opener = page.getByRole("button", { name: /Open commands/ });
  await expect(opener.locator("kbd")).toHaveText(/Ctrl\+K|⌘K/);
  await draft.focus();
  await page.keyboard.press("ControlOrMeta+k");
  await page.keyboard.type("gq?");
  await expect(draft).toHaveValue("gq?");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(visits).toHaveText("0");

  await opener.focus();
  await page.keyboard.type("gzq");
  await expect(visits).toHaveText("0");
  await page.keyboard.type("gq");
  await expect(visits).toHaveText("1");
  await page.keyboard.press("g");
  await draft.focus();
  await opener.focus();
  await page.keyboard.press("q");
  await expect(visits).toHaveText("1");

  await page.clock.install();
  await page.keyboard.press("g");
  await page.clock.fastForward(1_050);
  await page.keyboard.press("q");
  await expect(visits).toHaveText("1");

  await page.keyboard.press("?");
  const help = page.getByRole("dialog", { name: "Keyboard shortcuts" });
  const filter = help.getByRole("textbox", { name: "Filter shortcuts" });
  await expect(filter).toBeFocused();
  await expect(help.getByRole("region", { name: "Everywhere" }).getByText("Merge queue")).toBeVisible();
  await expect(help.getByRole("region", { name: "Lists" }).getByText("Toggle highlighted list item")).toBeVisible();
  await filter.fill("queue");
  await expect(help.getByRole("region", { name: "Lists" })).toHaveCount(0);
  const close = help.getByRole("button", { name: "Close keyboard shortcuts" });
  await close.focus();
  await page.keyboard.type("gq");
  await expect(visits).toHaveText("1");
  await page.keyboard.press("Tab");
  await expect(filter).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(help).toBeHidden();
  await expect(opener).toBeFocused();
});

test("a shell button opens the palette and selecting help preserves the original focus return", async ({ page }) => {
  const opener = page.getByRole("button", { name: /Open commands/ });
  await opener.click();
  const search = page.getByRole("combobox", { name: "Search commands" });
  await expect(search).toBeFocused();
  await search.fill("keyboard shortcuts");
  await expect(page.getByRole("option", { name: "Keyboard shortcuts" })).toBeVisible();
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  const help = page.getByRole("dialog", { name: "Keyboard shortcuts" });
  await expect(help.getByRole("textbox", { name: "Filter shortcuts" })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(help).toBeHidden();
  await expect(opener).toBeFocused();
});
