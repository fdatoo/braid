import { expect, test } from "@playwright/test";

test.beforeEach(async ({ page }) => {
  await page.goto("/e2e/fixtures/commands.html");
  await expect(page.getByRole("button", { name: /Open commands/ })).toBeVisible();
});

test("commands run from the keyboard and the list keeps its selection and typeahead semantics", async ({ page }) => {
  const errors: Error[] = [];
  page.on("pageerror", (error) => errors.push(error));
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
  expect(errors).toEqual([]);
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
  await expect(help.getByRole("checkbox", { name: "Single-key shortcuts" })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(help).toBeHidden();
  await expect(opener).toBeFocused();
});

test("disabling single keys leaves explicit list and queue commands usable", async ({ page }) => {
  const opener = page.getByRole("button", { name: /Open commands/ });
  await page.keyboard.press("?");
  const help = page.getByRole("dialog", { name: "Keyboard shortcuts" });
  const toggle = help.getByRole("checkbox", { name: "Single-key shortcuts" });
  await toggle.press("Space");
  await expect(toggle).not.toBeChecked();
  await expect(help.getByRole("region", { name: "Lists" })).toHaveCount(0);
  await expect(help.getByText("Merge queue")).toHaveCount(0);
  await page.keyboard.press("Escape");
  await expect(help).toBeHidden();

  await opener.focus();
  await page.keyboard.type("gq");
  await expect(page.getByLabel("Queue visits")).toHaveText("0");
  const list = page.getByRole("listbox", { name: "Issues" });
  const first = list.getByRole("option", { name: "First issue" });
  await list.focus();
  await expect(list).not.toHaveAttribute("aria-keyshortcuts", /./);
  await page.keyboard.press("x");
  const xray = list.getByRole("option", { name: "X-ray issue" });
  await expect(list).toHaveAttribute("aria-activedescendant", (await xray.getAttribute("id"))!);
  await expect(first).toHaveAttribute("aria-selected", "false");
  await expect(xray).toHaveAttribute("aria-selected", "false");
  await page.keyboard.press("Home");

  await page.keyboard.press("ControlOrMeta+k");
  const search = page.getByRole("combobox", { name: "Search commands" });
  await search.fill("highlighted");
  const select = page.getByRole("option", { name: "Toggle highlighted list item" });
  await expect(select).toBeEnabled();
  await expect(select.locator("kbd")).toHaveCount(0);
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect(first).toHaveAttribute("aria-selected", "true");

  await page.keyboard.press("ControlOrMeta+k");
  await search.fill("merge queue");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect(page.getByLabel("Queue visits")).toHaveText("1");
});
