// @vitest-environment node

import { encode } from "fast-png";
import { expect, test } from "vitest";
import { compare, readCapture } from "../../e2e/visual/compare";

function opaque(width: number, height: number, grayAt: (x: number, y: number) => number) {
  const data = new Uint8Array(width * height * 4);
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const gray = grayAt(x, y);
      data.set([gray, gray, gray, 255], (y * width + x) * 4);
    }
  }
  return { width, height, data };
}

test("the screenshot decoder preserves RGB pixels and supplies their opaque alpha", () => {
  const input = Buffer.from(encode({ width: 2, height: 1, channels: 3, data: Uint8Array.of(36, 70, 100, 200, 76, 1) }));
  expect(readCapture(input).data).toEqual(Uint8Array.of(36, 70, 100, 255, 200, 76, 1, 255));
});

test("the comparison rejects even one off-by-one interior color", () => {
  const base = opaque(20, 20, () => 128);
  expect(compare(base, base)).toEqual({ diff: null, nonAA: 0, aa: 0, aaLimit: 0 });
  const app = opaque(20, 20, (x, y) => x === 10 && y === 10 ? 129 : 128);
  const comparison = compare(base, app);
  expect(comparison.nonAA).toBe(1);
  expect(comparison.diff).not.toBeNull();
});

test("AA-only edge noise is accepted only inside the fringe budget", () => {
  const edge = (x: number, y: number, changedRows: number[]) =>
    x < 50 ? 0 : x > 50 ? 255 : changedRows.includes(y) ? 127 : 128;
  const base = opaque(100, 100, (x, y) => edge(x, y, []));
  const sparse = opaque(100, 100, (x, y) => edge(x, y, [10]));
  const dense = opaque(100, 100, (x, y) => edge(x, y, [10, 20]));
  expect(compare(base, sparse)).toEqual({ diff: null, nonAA: 0, aa: 1, aaLimit: 1 });
  expect(compare(base, dense)).toMatchObject({ nonAA: 0, aa: 2, aaLimit: 1 });
  expect(compare(base, dense).diff).not.toBeNull();
});

test("equally many pixels cannot substitute for the right dimensions", () => {
  expect(() => compare(opaque(10, 20, () => 0), opaque(20, 10, () => 0))).toThrow(/dimensions differ/);
});
