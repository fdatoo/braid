import { expect, test } from "@playwright/test";

test("the root route renders", async ({ page }) => {
  await page.goto("/");
  await expect(page.getByRole("heading", { name: "Braid", level: 1 })).toBeVisible();
});
