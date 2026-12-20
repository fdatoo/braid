import { existsSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const here = dirname(fileURLToPath(import.meta.url));
const webBraid = join(here, "braid.css");
const canvasBraid = join(here, "../../../design/canvas/braid.css");
const fontsCss = join(here, "fonts.css");

describe("braid.css", () => {
  it("ships byte-identically to the canvas source", () => {
    const web = readFileSync(webBraid);
    const canvas = readFileSync(canvasBraid);
    expect(web.length).toBeGreaterThan(0);
    expect(web.equals(canvas)).toBe(true);
  });

  it("keeps hex literals inside section 1 only", () => {
    const css = readFileSync(webBraid, "utf8");
    const base = css.indexOf("/* ---------- 2. Base");
    expect(base).toBeGreaterThan(0);
    expect(css.slice(base)).not.toMatch(/#[0-9a-fA-F]{3,8}\b/);
  });

  it("defines the normalized fixed tokens and uses them via var()", () => {
    const css = readFileSync(webBraid, "utf8");
    expect(css).toContain("--b-danger-fg: light-dark(#FFFFFF, #1E0C0A);");
    expect(css).toContain("--b-switch-thumb: #F5F4EF;");
    expect(css).toContain("--b-avatar-fallback-fg: #0E0E0C;");
    expect(css).toContain("color: var(--b-danger-fg);");
    expect(css).toContain("background: var(--b-switch-thumb);");
    expect(css).toContain("color: var(--b-avatar-fallback-fg);");
  });
});

describe("fonts.css", () => {
  it("declares both Atkinson families at 400, 500 and 600 with no external URLs", () => {
    const css = readFileSync(fontsCss, "utf8");
    expect(css).not.toMatch(/https?:\/\//);
    expect(css.match(/@font-face/g)).toHaveLength(12);
    for (const family of ["Atkinson Hyperlegible Next", "Atkinson Hyperlegible Mono"]) {
      for (const weight of [400, 500, 600]) {
        expect(css).toContain(`font-family: '${family}';`);
        expect(css).toContain(`font-weight: ${weight};`);
      }
    }
  });

  it("points every @font-face at a bundled file", () => {
    const css = readFileSync(fontsCss, "utf8");
    const srcs = [...css.matchAll(/src: url\(([^)]+)\)/g)].map((m) => m[1]);
    expect(srcs).toHaveLength(12);
    for (const src of srcs) {
      expect(existsSync(join(here, src))).toBe(true);
    }
  });
});
