import { expect, test } from "@playwright/test";
import { readdir, readFile } from "node:fs/promises";
import { sheets } from "./gallery-sheets";

test("the production bundle does not contain or render the gallery", async ({ page, request }) => {
  const dist = new URL("../dist/", import.meta.url);
  // A negative browser assertion on its own can pass before the dev app mounts.
  const root = await request.get("/");
  await expect(root).toBeOK();
  expect(await root.text()).toBe(await readFile(new URL("index.html", dist), "utf8"));

  // SPA fallback can return index.html with HTTP 200. Scan emitted assets as
  // well as the rendered page so an unreferenced gallery chunk fails too.
  const files = await readdir(dist, { recursive: true });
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
