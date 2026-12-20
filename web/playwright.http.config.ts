import { defineConfig } from "@playwright/test";

const port = Number(process.env.BRAID_HTTP_TEST_PORT ?? 4174);
if (!Number.isInteger(port) || port < 1 || port > 65535) {
  throw new Error("BRAID_HTTP_TEST_PORT must be an integer from 1 to 65535");
}
const baseURL = `http://127.0.0.1:${port}`;
const dev = process.env.BRAID_HTTP_TEST_DEV === "1";

export default defineConfig({
  testDir: "./e2e",
  testMatch: "web-http.spec.ts",
  use: { baseURL },
  webServer: [
    ...(dev ? [{ command: "pnpm dev:proxy", url: "http://127.0.0.1:5173/" }] : []),
    {
      command: "bash web/tools/http-test-server.sh",
      cwd: "..",
      env: { BRAID_HTTP_TEST_PORT: String(port) },
      url: `${baseURL}/readyz`,
      timeout: 240_000,
      gracefulShutdown: { signal: "SIGTERM", timeout: 10_000 },
    },
  ],
});
