import { expect, test } from "@playwright/test";

test("the production bundle renders the root route", async ({ page }) => {
  await page.goto("/");
  await expect(page.getByRole("heading", { name: "Braid", level: 1 })).toBeVisible();
});
