import { defineConfig } from "@playwright/test";

const port = Number(process.env.BRAID_PREVIEW_PORT ?? 4173);
if (!Number.isInteger(port) || port < 1 || port > 65535) {
  throw new Error("BRAID_PREVIEW_PORT must be an integer from 1 to 65535");
}
const baseURL = `http://127.0.0.1:${port}`;
const preview = process.env.BRAID_E2E_PREVIEW === "1";
const visual = process.env.BRAID_E2E_VISUAL === "1";
if (visual && preview) throw new Error("Visual tests require the development fixture server");

export default defineConfig({
  testDir: "./e2e",
  ...(visual ? {
    testMatch: "**/*.visual.spec.ts",
    outputDir: "test-results-visual",
    reporter: "list",
    fullyParallel: true,
    workers: 2,
  } : preview ? {
    testMatch: ["**/app.spec.ts", "**/foundations.spec.ts", "**/*.preview.spec.ts"],
  } : {
    testIgnore: ["**/*.preview.spec.ts", "**/*.visual.spec.ts"],
  }),
  use: visual
    ? { baseURL, browserName: "chromium", deviceScaleFactor: 1, locale: "en-US", timezoneId: "UTC", reducedMotion: "reduce" }
    : { baseURL },
  webServer: {
    command: preview ? `pnpm preview --host 127.0.0.1 --port ${port} --strictPort` : "pnpm dev:fixtures",
    url: preview ? baseURL : `${baseURL}/healthz`,
    reuseExistingServer: false,
  },
});
