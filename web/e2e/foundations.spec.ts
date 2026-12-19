import { expect, test } from "@playwright/test";

type Tokens = {
  colorScheme: string;
  bg: string;
  text: string;
  accent: string;
  dangerFg: string;
};

async function readTokens(page: import("@playwright/test").Page): Promise<Tokens> {
  return page.evaluate(() => {
    const cs = getComputedStyle(document.documentElement);
    return {
      colorScheme: cs.colorScheme,
      bg: cs.getPropertyValue("--b-bg").trim(),
      text: cs.getPropertyValue("--b-text").trim(),
      accent: cs.getPropertyValue("--b-accent").trim(),
      dangerFg: cs.getPropertyValue("--b-danger-fg").trim(),
    };
  });
}

async function setTheme(page: import("@playwright/test").Page, theme: "light" | "dark") {
  await page.evaluate((value) => document.documentElement.setAttribute("data-theme", value), theme);
}

const lightTokens: Tokens = {
  colorScheme: "light",
  bg: "#fbfaf7",
  text: "#1c1b18",
  accent: "#8b3fb3",
  dangerFg: "#1e0c0a",
};

const darkTokens: Tokens = {
  colorScheme: "dark",
  bg: "#0e0e0c",
  text: "#edece6",
  accent: "#d699f2",
  dangerFg: "#1e0c0a",
};

test("light theme resolves the light token pair", async ({ browser }) => {
  const context = await browser.newContext({ colorScheme: "light" });
  const page = await context.newPage();
  await page.goto("/");
  await setTheme(page, "light");
  await expect.poll(() => readTokens(page)).toEqual(lightTokens);
  await context.close();
});

test("dark theme resolves the dark token pair", async ({ browser }) => {
  const context = await browser.newContext({ colorScheme: "dark" });
  const page = await context.newPage();
  await page.goto("/");
  await setTheme(page, "dark");
  await expect.poll(() => readTokens(page)).toEqual(darkTokens);
  await context.close();
});

test("without data-theme the dark default holds under both OS preferences", async ({ browser }) => {
  for (const colorScheme of ["light", "dark"] as const) {
    const context = await browser.newContext({ colorScheme });
    const page = await context.newPage();
    await page.goto("/");
    await expect.poll(() => readTokens(page)).toEqual(darkTokens);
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
