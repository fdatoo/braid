import { decode, encode } from "fast-png";
import pixelmatch from "pixelmatch";

type Capture = { width: number; height: number; data: Uint8Array };

export function readCapture(buffer: Buffer): Capture {
  const { width, height, data, channels, depth } = decode(buffer);
  if (depth !== 8 || !(data instanceof Uint8Array) || (channels !== 3 && channels !== 4)) {
    throw new Error("expected an 8-bit RGB or RGBA browser screenshot");
  }
  if (channels === 4) return { width, height, data };
  const rgba = new Uint8Array(width * height * 4);
  for (let i = 0, j = 0; i < data.length; i += 3, j += 4) {
    rgba[j] = data[i];
    rgba[j + 1] = data[i + 1];
    rgba[j + 2] = data[i + 2];
    rgba[j + 3] = 255;
  }
  return { width, height, data: rgba };
}

export function compare(canvas: Capture, app: Capture) {
  const { width, height } = canvas;
  if (app.width !== width || app.height !== height) throw new Error("canvas and app screenshot dimensions differ");
  const diff = new Uint8Array(width * height * 4);
  // Same Chromium process, fonts and DPR: do not excuse any interior color
  // difference. Bound even pixels classified as AA to a small fringe (0.01%
  // of the image, at most 200 pixels) so the classifier cannot hide broad drift.
  const nonAA = pixelmatch(canvas.data, app.data, diff, width, height, { threshold: 0 });
  const total = pixelmatch(canvas.data, app.data, null, width, height, { threshold: 0, includeAA: true });
  const aa = total - nonAA;
  const aaLimit = Math.min(200, Math.floor(width * height / 10_000));
  const matches = nonAA === 0 && aa <= aaLimit;
  return { diff: matches ? null : Buffer.from(encode({ width, height, data: diff })), nonAA, aa, aaLimit };
}
