import { expect, test } from "vitest";
import config from "./vite.config";

test("Vite leaves ui-sdk core unbundled so primitives share one instance", () => {
  expect(config.optimizeDeps?.exclude).toContain("@ui-sdk/core");
});
