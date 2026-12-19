import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { createServer } from "vite";
import { operations } from "./canvas.mjs";
import { fixtureMiddleware } from "./server.mjs";

const port = Number(process.env.BRAID_PREVIEW_PORT ?? 4173);
if (!Number.isInteger(port) || port < 1 || port > 65535) {
  throw new Error("BRAID_PREVIEW_PORT must be an integer from 1 to 65535");
}

const document = JSON.parse(await readFile(new URL("../../src/api/openapi.json", import.meta.url), "utf8"));
const middleware = fixtureMiddleware(document, operations);
const visual = process.env.BRAID_E2E_VISUAL === "1" ? await import("../visual/http.mjs") : undefined;
const server = await createServer({
  root: fileURLToPath(new URL("../..", import.meta.url)),
  server: { host: "127.0.0.1", port, strictPort: true },
  plugins: [{
    name: "braid-fixtures",
    configureServer(server) {
      if (visual) {
        server.middlewares.use((req, res, next) => {
          visual.serveCanvas(req, res, next).catch(next);
        });
      }
      server.middlewares.use((req, res, next) => {
        middleware(req, res, next).catch(next);
      });
    },
  }],
});
await server.listen();
server.printUrls();
