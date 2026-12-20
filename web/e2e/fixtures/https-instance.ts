import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { request } from "node:http";
import { createServer } from "node:https";
import { createServer as tcpServer, type Server } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";

const host = "127.0.0.1";

async function listen(server: Server) {
  server.listen(0, host);
  await once(server, "listening");
  const address = server.address();
  if (!address || typeof address === "string") throw new Error("Missing TCP address");
  return address.port;
}

// Exercise real Secure cookies behind TLS termination. The upstream is fixed
// to the fresh instance, never selected by a browser-supplied URL or header.
export async function withInstance(run: (origin: string, token: string) => Promise<void>) {
  const data = mkdtempSync(join(tmpdir(), "braid-https-"));
  try {
    const key = join(data, "key.pem");
    const cert = join(data, "cert.pem");
    execFileSync("openssl", [
      "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
      "-subj", `/CN=${host}`, "-keyout", key, "-out", cert,
    ], { stdio: "ignore" });
    const reservation = tcpServer();
    const port = await listen(reservation);
    reservation.close();
    await once(reservation, "close");
    const proxy = createServer({ key: readFileSync(key), cert: readFileSync(cert) }, (req, res) => {
      const upstream = request({ host, port, method: req.method, path: req.url, headers: req.headers }, reply => {
        res.writeHead(reply.statusCode!, reply.headers);
        reply.on("error", () => res.destroy());
        reply.pipe(res);
      });
      upstream.on("error", () => res.destroy());
      res.on("close", () => upstream.destroy());
      req.pipe(upstream);
    });
    const origin = `https://${host}:${await listen(proxy)}`;
    try {
      writeFileSync(join(data, "braid.toml"),
        `http_port = ${port}\nhttps_ingress = true\nsetup_origin = "${origin}"\n`);
      const server = spawn("../target/release/braid", ["serve", "--data", data], {
        stdio: ["ignore", "pipe", "inherit"],
      });
      const exited = once(server, "close");
      const output = createInterface({ input: server.stdout });
      try {
        // Operator output stays in memory, outside Playwright's webServer logs.
        const lines = output[Symbol.asyncIterator]();
        const setup = await lines.next();
        if (setup.value !== `First-run setup: ${origin}/setup`) throw new Error("Unexpected setup URL");
        const token = (await lines.next()).value?.match(/^Setup token: (\S+)$/)?.[1];
        if (!token) throw new Error("Missing setup credential");
        await run(origin, token);
      } finally {
        output.close();
        server.kill("SIGTERM");
        await exited;
      }
    } finally {
      proxy.close();
      proxy.closeAllConnections();
    }
  } finally {
    rmSync(data, { recursive: true, force: true });
  }
}
