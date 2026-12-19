// @vitest-environment node

import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { expect, test } from "vitest";
import { lintSource } from "./check.mjs";

function fixture(name: string) {
  return readFileSync(new URL(`./fixtures/${name}`, import.meta.url), "utf8");
}

function findings(file: string, path = `src/routes/${file}`) {
  return lintSource(path, fixture(file)).map(({ rule, subject }) => [rule, subject]);
}

test.each([
  ["inner-html.ts", "innerHTML"],
  ["inner-html-const-key.ts", "innerHTML"],
  ["outer-html.ts", "outerHTML"],
  ["insert-adjacent-html.ts", "insertAdjacentHTML"],
  ["document-write.ts", "document.write"],
  ["document-write-destructured.ts", "document.write"],
  ["solid-inner-html.tsx", "innerHTML"],
  ["solid-inner-html-spread.tsx", "innerHTML"],
  ["function.ts", "Function"],
  ["function-alias.ts", "Function"],
  ["eval-destructured.ts", "eval"],
  ["eval.ts", "eval"],
  ["eval-alias.ts", "eval"],
])("[WA-11] rejects %s (%s)", (file, sink) => {
  expect(findings(file)).toEqual([["unsafe-sink", sink]]);
});

test.each([
  ["colors.css", ["#abcd", "RGB()", "hsl()", "rgba()", "hsla()"]],
  ["colors.tsx", ["hsl()", "#01234567", "rgb()", "#abc", "#def", "rgba()"]],
  ["colors-array.tsx", ["#abc"]],
  ["colors-call.tsx", ["#def", "hsl()"]],
])("rejects literal colors in %s", (file, colors) => {
  expect(findings(file)).toEqual(colors.map((color) => ["literal-color", color]));
});

test("only the delimited token section of the canonical stylesheet permits literal colors", () => {
  expect(findings("sections.css", "src/styles/braid.css")).toEqual([
    ["literal-color", "#abc"],
    ["literal-color", "#def"],
  ]);
  expect(findings("sections.css", "src/other/braid.css")).toEqual([
    ["literal-color", "#abc"],
    ["literal-color", "#abcdef"],
    ["literal-color", "rgb()"],
    ["literal-color", "#def"],
  ]);
  const missingEnd = fixture("sections.css").replace("/* ---------- 2. Base ---------- */", "");
  expect(lintSource("src/styles/braid.css", missingEnd)).toHaveLength(4);
});

test.each([
  ["ui-class.tsx", "class"],
  ["ui-class-list.tsx", "classList"],
  ["ui-class-spread.tsx", "classList"],
  ["slot-class-imperative.tsx", "classList"],
  ["ui-class-ref.tsx", "classList"],
  ["ui-class-ref-callback.tsx", "classList"],
  ["ui-class-name-assignment.tsx", "className"],
  ["ui-class-set-attribute.tsx", "class"],
  ["ui-class-list-alias.tsx", "classList"],
  ["wrapper-class.tsx", "class"],
  ["slot-class.tsx", "classList"],
])("rejects state classes on ui-sdk parts in %s", (file, attribute) => {
  expect(findings(file)).toEqual([["part-class", attribute]]);
});

test("rejects CSS class selectors on parts, not on their containers or children", () => {
  expect(findings("slot-class.css")).toEqual([
    ["part-class", ".pending"],
    ["part-class", '[class~="open"]'],
  ]);
  expect(findings("valid.css")).toEqual([]);
});

test("accepts text rendering, token references, data attributes and layout classes", () => {
  expect(findings("valid.tsx")).toEqual([]);
});

test("CLI checks nested source files and fails with their locations", () => {
  const cwd = mkdtempSync(join(tmpdir(), "braid-lint-"));
  const cli = fileURLToPath(new URL("./cli.mjs", import.meta.url));
  const run = () => spawnSync(process.execPath, [cli], { cwd, encoding: "utf8" });
  try {
    mkdirSync(join(cwd, "src/routes"), { recursive: true });
    writeFileSync(join(cwd, "src/routes/valid.tsx"), fixture("valid.tsx"));
    writeFileSync(join(cwd, "ignored.ts"), fixture("eval.ts"));
    expect(run().status).toBe(0);

    writeFileSync(join(cwd, "src/routes/failing.tsx"), fixture("solid-inner-html.tsx"));
    writeFileSync(join(cwd, "src/routes/failing.css"), fixture("colors.css"));
    const result = run();
    expect(result.status).toBe(1);
    expect(result.stderr).toMatch(/src\/routes\/failing\.tsx:1:7 .*unsafe-sink.*innerHTML/);
    expect(result.stderr).toMatch(/src\/routes\/failing\.css:2:13 .*literal-color.*#abcd/);
  } finally {
    rmSync(cwd, { recursive: true, force: true });
  }
});
