import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import { sheets } from "./gallery-sheets";

async function checkAccessibility(page: Page) {
  const { violations } = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "best-practice"])
    .analyze();
  expect(violations).toEqual([]);
}

test.describe("development gallery", () => {
  test.use({ reducedMotion: "reduce" });

  for (const sheet of sheets) {
    test(`${sheet.path} renders a named sheet with no axe violations`, async ({ page }) => {
      await page.setViewportSize({ width: 1440, height: sheet.height });
      await page.goto(sheet.path);
      await expect(page.getByRole("heading", { level: 1, name: sheet.title })).toBeVisible();
      await expect(page.getByRole("navigation", { name: "Gallery sheets" }).getByRole("link")).toHaveCount(5);
      await expect(page.getByRole("navigation", { name: "Gallery sheets" }).locator('[aria-current="page"]')).toHaveCount(1);
      await checkAccessibility(page);
    });
  }

  test("gallery navigation links the sheets", async ({ page }) => {
    await page.goto("/_gallery");
    const nav = page.getByRole("navigation", { name: "Gallery sheets" });
    await nav.getByRole("link", { name: "Controls" }).click();
    await expect(page).toHaveURL("/_gallery/controls");
    await nav.getByRole("link", { name: "Foundations" }).click();
    await expect(page.getByRole("heading", { level: 1, name: "Foundations" })).toBeVisible();
  });

  test("controls show hover, focus and pending before interaction", async ({ page }) => {
    await page.goto("/_gallery/controls");
    const hover = page.locator('[data-gallery-state="hover"]');
    await expect(hover.getByRole("button", { name: "Hover" })).toBeVisible();
    await expect(hover).toHaveCSS("filter", "brightness(1.08)");
    const focus = page.locator('[data-gallery-state="focus-visible"]');
    const focusButton = focus.getByRole("button", { name: "Focus visible" });
    await expect(focusButton).not.toBeFocused();
    await expect(focus).toHaveCSS("outline-style", "solid");
    await expect(focus).toHaveCSS("outline-width", "2px");
    const field = page.locator('[data-gallery-state="focused-field"]').getByRole("textbox", { name: "Repository name" });
    await expect(field).toHaveValue("braid-cli");
    await expect(field).not.toBeFocused();
    await expect(field).not.toHaveCSS("box-shadow", "none");

    const merge = page.getByRole("button", { name: "Merging" });
    await expect(merge).toHaveAttribute("aria-busy", "true");
    await expect(merge.locator('[data-slot="spinner"]')).toBeVisible();
    await page.getByRole("button", { name: "Finish merge" }).click();
    await expect(merge).not.toHaveAttribute("aria-busy", "true");
    await merge.press("Enter");
    await expect(merge).toHaveAttribute("aria-busy", "true");
    await expect(merge).toBeFocused();
    await page.getByRole("button", { name: "Finish merge" }).click();
    await expect(merge).not.toHaveAttribute("aria-busy", "true");
    await field.press("End");
    await expect(field).toBeFocused();

    await expect(page.getByRole("textbox", { name: "Repository name" }).and(page.locator('[aria-invalid="true"]')))
      .toHaveAccessibleDescription("braid already exists in jonas.");
    await expect(page.getByRole("checkbox", { name: "Select all" })).toHaveAttribute("aria-checked", "mixed");
  });

  test("pagination keeps the selected page in the URL", async ({ page }) => {
    await page.goto("/_gallery/controls");
    const pagination = page.getByRole("navigation", { name: "Commits pages" });
    await pagination.getByRole("link", { name: "Older" }).click();
    await expect(page).toHaveURL("/_gallery/controls?page=3");
    await expect(pagination.getByRole("link", { name: "Older" })).toHaveAttribute("href", "/_gallery/controls?page=4");
    const current = pagination.locator('[aria-current="page"]');
    await expect(current).toHaveCount(1);
    await expect(current).toHaveText("3");
    await page.reload();
    await expect(current).toHaveText("3");
  });

  test("X selects the highlighted row without deselecting the rest", async ({ page }) => {
    await page.goto("/_gallery/data");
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

  test("data sheet shows the changed lines, review, six checks and timeline", async ({ page }) => {
    await page.goto("/_gallery/data");
    const diff = page.getByRole("group", { name: "Diff for queue/batcher.rs" });
    await expect(diff.locator("del")).toHaveText("pending[..1].to_vec()");
    await expect(diff.locator("ins")).toHaveText("Batch::default()");
    await expect(diff.getByRole("article", { name: "Review thread" })).toContainText(
      "Does order hold for changes touching the same file?",
    );
    const viewed = diff.getByRole("checkbox", { name: "Viewed" });
    await expect(viewed).not.toBeChecked();
    await viewed.press("Space");
    await expect(viewed).toBeChecked();

    const checks = page.getByRole("list", { name: "Pipeline checks" });
    await expect(checks.getByRole("listitem")).toHaveText([
      "build 1m 12s", "unit 48s", "e2e-queue running on runner-2 4m 02s", "lint 3 errors 22s",
      "integration queue only −", "docs-preview no docs changed −",
    ], { useInnerText: true });
    await expect(checks.getByRole("img", { name: "Passed" })).toHaveCount(2);
    for (const status of ["Running", "Failed", "Waiting", "Skipped"]) {
      await expect(checks.getByRole("img", { name: status })).toBeVisible();
    }
    const timeline = page.getByRole("list", { name: "Pull request activity" });
    await expect(timeline.getByRole("listitem")).toHaveCount(3);
    await expect(timeline.locator('[data-slot="timeline-title"]')).toHaveText([
      "mira opened this · yesterday", "4 commits pushed", "jonas added this to the merge queue · 2m",
    ]);
    await expect(timeline.locator('[aria-current="step"]')).toContainText("jonas added this to the merge queue");
  });

  test("hover card content is available without hovering", async ({ page }) => {
    await page.goto("/_gallery/overlays");
    const card = page.locator('[data-slot="hover-card-content"]');
    await expect(card.getByText("mira", { exact: true })).toBeVisible();
    await expect(card.getByText("Maintainer · braid")).toBeVisible();
    await expect(card.getByText("3 open pull requests · 1 session running")).toBeVisible();
    await expect(card.getByText("Local time 14:20")).toBeVisible();
  });

  test("opened dialog traps keyboard focus and restores it on Escape", async ({ page }) => {
    await page.goto("/_gallery/overlays");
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
    await page.goto("/_gallery/overlays");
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
