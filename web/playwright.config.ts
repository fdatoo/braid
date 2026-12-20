import { defineConfig } from "@playwright/test";

const port = Number(process.env.BRAID_PREVIEW_PORT ?? 4173);
if (!Number.isInteger(port) || port < 1 || port > 65535) {
  throw new Error("BRAID_PREVIEW_PORT must be an integer from 1 to 65535");
}
const baseURL = `http://127.0.0.1:${port}`;
const preview = process.env.BRAID_E2E_PREVIEW === "1";

export default defineConfig({
  testDir: "./e2e",
  ...(preview
    ? { testMatch: ["**/app.spec.ts", "**/foundations.spec.ts", "**/*.preview.spec.ts"] }
    : { testIgnore: ["**/*.preview.spec.ts", "**/web-http.spec.ts"] }),
  use: { baseURL },
  webServer: {
    command: preview ? `pnpm preview --host 127.0.0.1 --port ${port} --strictPort` : "pnpm dev:fixtures",
    url: preview ? baseURL : `${baseURL}/healthz`,
    reuseExistingServer: false,
  },
});
