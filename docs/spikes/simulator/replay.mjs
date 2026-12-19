import { readFileSync } from "node:fs";
import { WASI } from "node:wasi";

const wasi = new WASI({ version: "preview1", args: ["spike", process.argv[2] ?? "42"] });
const imports = wasi.getImportObject();
for (const name of ["clock_time_get", "clock_res_get", "random_get", "poll_oneoff"]) {
  imports.wasi_snapshot_preview1[name] = () => {
    throw new Error(`unexpected WASI call: ${name}`);
  };
}
const bytes = readFileSync("target/wasm32-wasip1/release/simulator-spike.wasm");
const { instance } = await WebAssembly.instantiate(bytes, imports);
process.exitCode = wasi.start(instance);
