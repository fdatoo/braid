import { readdirSync, readFileSync } from "node:fs";
import { join, sep } from "node:path";
import { isSourceFile, lintSource } from "./check.mjs";

const advice = {
  "unsafe-sink": "Render typed data as Solid elements or text.",
  "literal-color": "Use a token from braid.css.",
  "part-class": "Style parts through data-slot and data-* state attributes.",
};

const sources = readdirSync("src", { recursive: true, withFileTypes: true })
  .filter((entry) => (entry.isFile() || entry.isSymbolicLink()) && isSourceFile(entry.name))
  .map((entry) => join(entry.parentPath, entry.name).replaceAll(sep, "/"))
  .sort();

for (const file of sources) {
  try {
    const source = readFileSync(file, "utf8");
    for (const { rule, subject, offset } of lintSource(file, source)) {
      const lines = source.slice(0, offset).split(/\r\n|\r|\n/);
      console.error(`${file}:${lines.length}:${lines.at(-1).length + 1} [${rule}] ${subject}. ${advice[rule]}`);
      process.exitCode = 1;
    }
  } catch (error) {
    console.error(`${file}: ${error.message}`);
    process.exitCode = 1;
  }
}
