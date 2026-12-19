import { readFileSync } from "node:fs";
import { parse } from "smol-toml";

export type Artboard = {
  file: string;
  width: number;
  height: number;
  milestone: number;
} & ({ kind: "reference" } | { kind: "screen"; route: string });

export function milestoneNumber(value: unknown) {
  if (typeof value !== "string" || !/^M[0-9]$/.test(value)) {
    throw new Error(`expected milestone M0 to M9, got ${String(value)}`);
  }
  return Number(value.slice(1));
}

export function readArtboards(): Artboard[] {
  const path = new URL("../../../design/artboards.toml", import.meta.url);
  const { artboard } = parse(readFileSync(path, "utf8"));
  if (!Array.isArray(artboard) || artboard.length === 0) throw new Error("artboards.toml has no artboards");

  const files = new Set<string>();
  return artboard.flatMap((row): Artboard[] => {
    if (!row || typeof row !== "object" || Array.isArray(row)) throw new Error("invalid artboard row");
    const { file, size, kind, status, milestone, route } = row as Record<string, unknown>;
    if (typeof file !== "string" || !/^[a-z0-9-]+\.dc\.html$/i.test(file) || files.has(file)) {
      throw new Error(`invalid or duplicate artboard file: ${String(file)}`);
    }
    files.add(file);
    if (kind === "decision" && status === "closed" && milestone === undefined) return [];
    if (!Array.isArray(size) || size.length !== 2 || !size.every((n) => typeof n === "number" && Number.isSafeInteger(n) && n > 0)) {
      throw new Error(`${file}: expected a positive integer viewport [width, height]`);
    }
    const [width, height] = size as [number, number];
    const board = { file, width, height, milestone: milestoneNumber(milestone) };
    if (kind === "reference" && route === undefined) return [{ ...board, kind: "reference" }];
    if (typeof route !== "string" || !route.trim()) throw new Error(`${file}: expected an app route or overlay`);
    return [{ ...board, kind: "screen", route }];
  });
}
