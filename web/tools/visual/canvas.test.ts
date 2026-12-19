// @vitest-environment node

import { readFileSync } from "node:fs";
import { expect, test } from "vitest";
import { renderCanvas } from "./canvas.mjs";

const foundations = readFileSync(new URL("../../../design/canvas/DS-Foundations.dc.html", import.meta.url), "utf8");

test.each(["light", "dark"])("renders the %s export as static HTML with local assets", (theme) => {
  const html = renderCanvas(foundations, theme);
  expect(html).toContain(`<div class="b-app" data-theme="${theme}"`);
  expect(html).toContain('href="/__braid_canvas/braid.css"');
  expect(html).toContain('href="/__braid_canvas/fonts.css"');
  expect(html).toContain('class="b-app ds-cell" data-theme="dark"');
  expect(html).toContain('class="b-app ds-cell" data-theme="light"');
  expect(html).toContain("Every value below is a CSS custom property.");
  expect(html).not.toMatch(/<script|<helmet|<x-dc|\{\{|fonts\.googleapis\.com/);
});

test.each([
  ["unbound prop", foundations.replace("Foundations</h1>", "{{heading}}</h1>"), /unresolved expression/],
  ["unbound wrapper text", foundations.replace("<x-dc>", "<x-dc>{{heading}}"), /unresolved expression/],
  ["directive", foundations.replace("<header ", '<header x-if="show" '), /unsupported attribute x-if/],
  ["data directive", foundations.replace("<header ", '<header data-dc-if="show" '), /unsupported attribute data-dc-if/],
  ["directive element", foundations.replace("<header ", "<x-repeat ").replace("</header>", "</x-repeat>"), /unsupported element x-repeat/],
  ["script logic", foundations.replace("this.props.theme", 'this.props.theme.toUpperCase()'), /unsupported canvas logic/],
  ["missing theme binding", foundations.replace("{{theme}}", "dark"), /expected a theme binding/],
])("rejects %s instead of capturing a partial export", (_, source, error) => {
  expect(() => renderCanvas(source, "dark")).toThrow(error);
});
