import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page, type TestInfo } from "@playwright/test";
import { writeFile } from "node:fs/promises";
import { sheets } from "../gallery-sheets";
import { milestoneNumber, readArtboards, type Artboard } from "./artboards";
import { compare, readCapture } from "./compare";

const milestone = milestoneNumber(process.env.BRAID_VISUAL_MILESTONE ?? "M0");
type Theme = "light" | "dark";
type Scenario = (page: Page, theme: Theme) => Promise<void>;

async function open(page: Page, path: string) {
  const response = await page.goto(path);
  if (!response?.ok()) {
    throw new Error(`${path}: HTTP ${response?.status() ?? "no response"}\n${await response?.text() ?? ""}`);
  }
}

function gallery(path: string): Scenario {
  const sheet = sheets.find((item) => item.path === path);
  if (!sheet) throw new Error(`unknown gallery sheet: ${path}`);
  return async (page, theme) => {
    await open(page, sheet.path);
    await expect(page.getByRole("heading", { level: 1, name: sheet.title, exact: true })).toBeVisible();
    const root = page.getByRole("main");
    // The gallery does not wire Preferences yet. Apply the theme attribute at
    // the same .b-app boundary as the canvas, and on html for portaled content.
    await root.evaluate((element, value) => {
      element.setAttribute("data-theme", value);
      document.documentElement.setAttribute("data-theme", value);
    }, theme);
    await expect(root).toHaveCSS("color-scheme", theme);
  };
}

// Register how to reach each exact canvas state with the fixture seed. A route
// alone cannot distinguish loading, error and overlay states, or a SPA fallback.
const scenarios = new Map<string, (route: string) => Scenario>([
  ["DS-Foundations.dc.html", gallery],
  ["DS-Controls.dc.html", (route) => gallery(`${route}/controls`)],
  ["DS-Overlays.dc.html", (route) => gallery(`${route}/overlays`)],
  ["DS-Data.dc.html", (route) => gallery(`${route}/data`)],
  ["DS-Composites.dc.html", (route) => gallery(`${route}/composites`)],
]);

async function capture(page: Page, { width, height }: Artboard) {
  const loaded = await page.evaluate(async () => {
    const faces = await Promise.all(["Next", "Mono"].map((family) =>
      document.fonts.load(`400 16px "Atkinson Hyperlegible ${family}"`, "Braid"),
    ));
    await document.fonts.ready;
    return faces.map((family) => family.some((face) => face.status === "loaded"));
  });
  expect(loaded, "both bundled Atkinson fonts must be available").toEqual([true, true]);
  const buffer = await page.screenshot({ animations: "disabled", caret: "hide", scale: "css" });
  const png = readCapture(buffer);
  expect([png.width, png.height], "capture uses the exact TOML viewport").toEqual([width, height]);
  return { buffer, png };
}

async function captureCanvas(page: Page, board: Artboard, theme: Theme) {
  const errors: string[] = [];
  page.on("console", (message) => {
    if (message.type() === "error") errors.push(message.text());
  });
  page.on("pageerror", (error) => errors.push(error.message));
  await open(page, `/__braid_canvas/${theme}/${board.file}`);
  const artboard = page.locator(`body > .b-app[data-theme="${theme}"]`);
  await expect(artboard).toBeVisible();
  await expect(artboard).toHaveCSS("color-scheme", theme);
  const result = await capture(page, board);
  expect(errors, "canvas must render without asset or runtime errors").toEqual([]);
  return result;
}

async function savePng(info: TestInfo, name: string, buffer: Buffer) {
  await writeFile(info.outputPath(`${name}.png`), buffer);
}

for (const board of readArtboards()) {
  const scenario = board.kind === "screen" ? scenarios.get(board.file)?.(board.route) : undefined;
  if (!scenario && board.milestone > milestone) {
    const target = board.kind === "screen" ? `: ${board.route}` : "";
    test.skip(`${board.file} pending M${board.milestone}${target}`, () => {});
    continue;
  }

  test.describe(board.file, () => {
    if (board.kind === "screen" && !scenario) {
      test("has an app scenario", () => {
        throw new Error(`Missing M${board.milestone} app scenario for ${board.route}. Register the matching fixture state.`);
      });
    }

    for (const theme of ["light", "dark"] as const) {
      test.describe(theme, () => {
        test.use({ viewport: { width: board.width, height: board.height }, colorScheme: theme });

        if (!scenario) {
          test(board.kind === "reference" ? "renders reference layout only" : "renders canvas export", async ({ page }, info) => {
            const canvas = await captureCanvas(page, board, theme);
            await savePng(info, "canvas", canvas.buffer);
          });
        } else {
          test("matches the canvas and has no axe violations", async ({ page, context }, info) => {
            const canvasPage = await context.newPage();
            const canvas = await captureCanvas(canvasPage, board, theme);
            await canvasPage.close();
            await scenario(page, theme);
            const app = await capture(page, board);
            const result = compare(canvas.png, app.png);
            if (result.diff) {
              await savePng(info, "canvas", canvas.buffer);
              await savePng(info, "app", app.buffer);
              await savePng(info, "diff", result.diff);
            }
            expect.soft(result.nonAA, "non-AA mismatched pixels").toBe(0);
            expect.soft(result.aa, "AA mismatched pixels").toBeLessThanOrEqual(result.aaLimit);

            const { violations } = await new AxeBuilder({ page }).analyze();
            if (violations.length) {
              await writeFile(info.outputPath("axe-violations.json"), JSON.stringify(violations, null, 2));
            }
            expect(violations.map(({ id, nodes }) => ({
              id,
              targets: nodes.map(({ target }) => target),
            })), "axe violations").toEqual([]);
          });
        }
      });
    }
  });
}
