import solid from "@solidjs/vite-plugin";
import { defineConfig } from "vitest/config";

export default defineConfig({
  plugins: [solid()],
  optimizeDeps: { exclude: ["@ui-sdk/core"] },
  test: {
    // The Solid plugin resolves its browser runtime for DOM tests.
    environment: "jsdom",
    include: ["**/*.test.{ts,tsx}"],
  },
});
