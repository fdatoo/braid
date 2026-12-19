import { readFile } from "node:fs/promises";
import { canvasPath, renderCanvas } from "./canvas.mjs";

const exports = new URL("../../../design/canvas/", import.meta.url);
const styles = new URL("../../src/styles/", import.meta.url);
const csp = "default-src 'none'; style-src 'self' 'unsafe-inline'; font-src 'self'; img-src 'self' data:; base-uri 'none'; form-action 'none'";

export async function serveCanvas(req, res, next) {
  const pathname = req.url?.split("?", 1)[0];
  if (!pathname?.startsWith(canvasPath)) return next();
  const path = pathname.slice(canvasPath.length);
  const board = /^(light|dark)\/([a-z0-9-]+\.dc\.html)$/i.exec(path);

  try {
    let type, body;
    if (req.method !== "GET") {
      res.writeHead(405, { Allow: "GET" }).end();
      return;
    } else if (board) {
      body = renderCanvas(await readFile(new URL(board[2], exports), "utf8"), board[1]);
      type = "text/html; charset=utf-8";
    } else if (path === "braid.css" || path === "fonts.css") {
      body = await readFile(new URL(path, path === "braid.css" ? exports : styles));
      type = "text/css; charset=utf-8";
    } else if (/^fonts\/[a-z0-9-]+\.woff2$/.test(path)) {
      body = await readFile(new URL(path, styles));
      type = "font/woff2";
    } else {
      res.writeHead(404).end();
      return;
    }
    res.writeHead(200, { "Content-Type": type, "Content-Security-Policy": csp }).end(body);
  } catch (error) {
    res.writeHead(error.code === "ENOENT" ? 404 : 500, { "Content-Type": "text/plain; charset=utf-8" })
      .end(`${path}: ${error.message}`);
  }
}
