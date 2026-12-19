import { expect, test, type Page } from "@playwright/test";

type Mode = "light" | "dark";

// Expected light and dark values for every color token in section 1 of
// braid.css. Fixed tokens resolve to the same value in both modes.
const palettes: Record<string, Record<Mode, string>> = {
  "--b-bg": { light: "#FBFAF7", dark: "#0E0E0C" },
  "--b-panel": { light: "#F3F2EE", dark: "#141412" },
  "--b-raised": { light: "#ECEBE6", dark: "#1C1C19" },
  "--b-float": { light: "#FFFFFF", dark: "#1A1A17" },
  "--b-line": { light: "#DEDCD5", dark: "#2B2B27" },
  "--b-line-2": { light: "#C9C7BF", dark: "#3A3A35" },
  "--b-text": { light: "#1C1B18", dark: "#EDECE6" },
  "--b-text-2": { light: "#55534C", dark: "#A8A69D" },
  "--b-text-3": { light: "#6B6962", dark: "#8C8A81" },
  "--b-accent": { light: "#8B3FB3", dark: "#D699F2" },
  "--b-accent-fg": { light: "#FFFFFF", dark: "#1A0F20" },
  "--b-accent-soft": { light: "#F3E6FA", dark: "#2A1F30" },
  "--b-success": { light: "#2E7D45", dark: "#8FD19E" },
  "--b-warning": { light: "#9A6A12", dark: "#E8C27C" },
  "--b-danger": { light: "#B8382B", dark: "#F0958A" },
  "--b-info": { light: "#2F64C4", dark: "#8AB4FF" },
  "--b-merged": { light: "#8B3FB3", dark: "#D699F2" },
  "--b-success-soft": { light: "#E4F3E8", dark: "#15261A" },
  "--b-warning-soft": { light: "#FAF0DC", dark: "#2A2316" },
  "--b-danger-soft": { light: "#FBE6E3", dark: "#2B1715" },
  "--b-info-soft": { light: "#E5EDFB", dark: "#161E2C" },
  "--b-diff-add": { light: "#E6F4EA", dark: "#12241A" },
  "--b-diff-del": { light: "#FBE9E7", dark: "#2B1715" },
  "--b-diff-add-word": { light: "#BFE5CA", dark: "#1F4A2C" },
  "--b-diff-del-word": { light: "#F5C4BE", dark: "#5A2620" },
  "--b-p1": { light: "#E8A87C", dark: "#E8A87C" },
  "--b-p2": { light: "#8AB4FF", dark: "#8AB4FF" },
  "--b-p3": { light: "#7CCFC0", dark: "#7CCFC0" },
  "--b-p4": { light: "#F2C46D", dark: "#F2C46D" },
  "--b-p5": { light: "#C3B1FF", dark: "#C3B1FF" },
  "--b-danger-fg": { light: "#1E0C0A", dark: "#1E0C0A" },
  "--b-switch-thumb": { light: "#F5F4EF", dark: "#F5F4EF" },
  "--b-avatar-fallback-fg": { light: "#0E0E0C", dark: "#0E0E0C" },
};

function hexToRgb(hex: string): string {
  const value = hex.replace("#", "");
  const r = parseInt(value.slice(0, 2), 16);
  const g = parseInt(value.slice(2, 4), 16);
  const b = parseInt(value.slice(4, 6), 16);
  return `rgb(${r}, ${g}, ${b})`;
}

function expectedPalette(mode: Mode) {
  const colors: Record<string, string> = {};
  for (const [token, pair] of Object.entries(palettes)) {
    colors[token] = hexToRgb(pair[mode]);
  }
  return { colorScheme: mode, colors };
}

// Resolve each token through a real CSS property on a temporary probe
// element. getPropertyValue on a custom property returns the authored
// serialization (light-dark(...) or uppercase hex) in dev, while the
// computed color is the rendered value in both dev and production.
async function readPalette(page: Page) {
  return page.evaluate((tokens) => {
    const probe = document.createElement("div");
    probe.style.position = "absolute";
    probe.style.visibility = "hidden";
    document.body.appendChild(probe);
    const colors: Record<string, string> = {};
    try {
      for (const token of tokens) {
        probe.style.color = `var(${token})`;
        colors[token] = getComputedStyle(probe).color;
      }
    } finally {
      probe.remove();
    }
    return {
      colorScheme: getComputedStyle(document.documentElement).colorScheme,
      colors,
    };
  }, Object.keys(palettes));
}

async function setTheme(page: Page, theme: Mode) {
  await page.evaluate((value) => document.documentElement.setAttribute("data-theme", value), theme);
}

test("light theme resolves the light token pair", async ({ browser }) => {
  const context = await browser.newContext({ colorScheme: "light" });
  const page = await context.newPage();
  await page.goto("/");
  await setTheme(page, "light");
  await expect.poll(() => readPalette(page)).toEqual(expectedPalette("light"));
  await context.close();
});

test("dark theme resolves the dark token pair", async ({ browser }) => {
  const context = await browser.newContext({ colorScheme: "dark" });
  const page = await context.newPage();
  await page.goto("/");
  await setTheme(page, "dark");
  await expect.poll(() => readPalette(page)).toEqual(expectedPalette("dark"));
  await context.close();
});

test("without data-theme the dark default holds under both OS preferences", async ({ browser }) => {
  for (const colorScheme of ["light", "dark"] as const) {
    const context = await browser.newContext({ colorScheme });
    const page = await context.newPage();
    await page.goto("/");
    await expect.poll(() => readPalette(page)).toEqual(expectedPalette("dark"));
    await context.close();
  }
});

test("bundled Atkinson fonts load with no external font requests", async ({ browser }) => {
  const context = await browser.newContext();
  const page = await context.newPage();
  const externalFonts: string[] = [];
  page.on("request", (request) => {
    const url = request.url();
    if (url.includes("fonts.googleapis.com") || url.includes("fonts.gstatic.com")) {
      externalFonts.push(url);
    }
  });
  await page.goto("/");
  const loaded = await page.evaluate(async () => {
    await document.fonts.ready;
    const checks: Record<string, boolean> = {};
    for (const family of ["Atkinson Hyperlegible Next", "Atkinson Hyperlegible Mono"]) {
      for (const weight of [400, 500, 600]) {
        const faces = await document.fonts.load(`${weight} 16px "${family}"`, "Braid");
        checks[`${family} ${weight}`] =
          faces.length > 0 && document.fonts.check(`${weight} 16px "${family}"`, "Braid");
      }
    }
    return checks;
  });
  expect(loaded).toEqual({
    "Atkinson Hyperlegible Next 400": true,
    "Atkinson Hyperlegible Next 500": true,
    "Atkinson Hyperlegible Next 600": true,
    "Atkinson Hyperlegible Mono 400": true,
    "Atkinson Hyperlegible Mono 500": true,
    "Atkinson Hyperlegible Mono 600": true,
  });
  expect(externalFonts).toEqual([]);
  await context.close();
});
