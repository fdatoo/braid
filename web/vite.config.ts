import solid from "@solidjs/vite-plugin";
import { defineConfig } from "vitest/config";

export default defineConfig({
  plugins: [solid(), {
    name: "braid-embedded-assets",
    apply: "build",
    generateBundle(_, bundle) {
      // Cargo includes this table and the exact files named by Vite. Do not
      // mark an arbitrary public file immutable based on its extension.
      const entries = Object.keys(bundle).filter((name) => name !== "index.html").sort();
      for (const name of entries) {
        if (!/^assets\/[A-Za-z0-9_.-]+-[A-Za-z0-9_-]{8}\.[A-Za-z0-9]+$/.test(name)) {
          this.error(`Cannot embed non-hashed bundle output: ${name}`);
        }
      }
      this.emitFile({
        type: "asset",
        fileName: ".vite/braid-assets.rs",
        source: `&[\n${entries.map((name) =>
          `    HashedAsset::new("/${name}", include_bytes!("../${name}")),`).join("\n")}\n]\n`,
      });
    },
  }, {
    name: "braid-vite-proxy",
    apply: "serve",
    config(_, { mode }) {
      if (mode === "braid-proxy") {
        return { server: { host: "127.0.0.1", port: 5173, strictPort: true, hmr: false, ws: false } };
      }
    },
  }],
  // Release output consists of the shell and Vite's versioned assets only.
  publicDir: false,
  optimizeDeps: { exclude: ["@ui-sdk/core"] },
  test: {
    // The Solid plugin resolves its browser runtime for DOM tests.
    environment: "jsdom",
    include: ["**/*.test.{ts,tsx}"],
  },
});
