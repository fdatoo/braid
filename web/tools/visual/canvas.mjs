import { defaultTreeAdapter as tree, parse, serialize } from "parse5";

export const canvasPath = "/__braid_canvas/";
const atkinson = "https://fonts.googleapis.com/css2?family=Atkinson+Hyperlegible+Next:wght@400;500;600&family=Atkinson+Hyperlegible+Mono:wght@400;500;600&display=swap";
const sheet = (node) => node.tagName === "link" && attr(node, "rel") === "stylesheet";
const attr = (node, name) => node.attrs.find((attribute) => attribute.name === name)?.value;
const elements = (node) => node.childNodes.filter(tree.isElementNode);

function only(nodes, description) {
  if (nodes.length !== 1) throw new Error(`expected one ${description}, got ${nodes.length}`);
  return nodes[0];
}

function setAttr(node, name, value) {
  node.attrs.find((attribute) => attribute.name === name).value = value;
}

function assertStatic(node) {
  if (tree.isElementNode(node)) {
    if (node.tagName.includes("-") || ["base", "helmet", "iframe", "object", "script", "template"].includes(node.tagName)) {
      throw new Error(`unsupported element ${node.tagName}`);
    }
    for (const { name, prefix } of node.attrs) {
      if (/^(?:x[:-]|v[:-]|dc[:-]|data-dc(?:[:-]|$)|[:@#]|on)/i.test(prefix ? `${prefix}:${name}` : name)) {
        throw new Error(`unsupported attribute ${name}`);
      }
    }
  }
  for (const child of node.childNodes ?? []) assertStatic(child);
}

// The checked-in exports are static except for the root theme prop. Interpret
// only that shape, never evaluate their DCLogic or try to emulate support.js.
export function renderCanvas(source, theme) {
  if (theme !== "light" && theme !== "dark") throw new Error(`invalid theme: ${theme}`);
  const document = parse(source);
  const html = only(elements(document), "html element");
  const head = only(elements(html).filter((node) => node.tagName === "head"), "head");
  const body = only(elements(html).filter((node) => node.tagName === "body"), "body");
  const support = only(elements(head).filter((node) => node.tagName === "script"), "support script");
  if (support.attrs.length !== 1 || attr(support, "src") !== "./support.js" || serialize(support).trim()) {
    throw new Error("unsupported canvas script");
  }
  tree.detachNode(support);

  const css = only(elements(head).filter(sheet), "canonical stylesheet");
  if (attr(css, "href") !== "./braid.css") throw new Error("expected the canonical braid.css");
  setAttr(css, "href", `${canvasPath}braid.css`);

  const wrapper = only(elements(body).filter((node) => node.tagName === "x-dc"), "x-dc wrapper");
  const logic = only(elements(body).filter((node) => node.tagName === "script"), "canvas logic script");
  const props = JSON.parse(attr(logic, "data-props") ?? "null");
  if (attr(logic, "type") !== "text/x-dc" || attr(logic, "data-dc-script") !== "" ||
      logic.attrs.length !== 3 || !props || Object.keys(props).some((key) => key !== "theme" && key !== "$preview") ||
      serialize(logic).trim().replace(/\s+/g, " ") !==
        "class Component extends DCLogic { renderVals() { return { theme: this.props.theme ?? 'dark' }; } }") {
    throw new Error("unsupported canvas logic");
  }
  tree.detachNode(logic);

  const helmet = only(elements(wrapper).filter((node) => node.tagName === "helmet"), "helmet");
  const root = only(elements(wrapper).filter((node) => node !== helmet), "artboard root");
  if (wrapper.attrs.length || helmet.attrs.length) throw new Error("unsupported x-dc or helmet attributes");
  if (attr(root, "data-theme") !== "{{theme}}") throw new Error("expected a theme binding on the artboard root");
  setAttr(root, "data-theme", theme);
  if (serialize(document).includes("{{")) throw new Error("unresolved expression in static canvas");
  for (const container of [wrapper, helmet]) {
    if (container.childNodes.some((node) => tree.isTextNode(node) && node.value.trim())) {
      throw new Error(`unexpected text in ${container.tagName}`);
    }
  }

  const fonts = only(elements(helmet).filter(sheet), "canvas font stylesheet");
  if (attr(fonts, "href") !== atkinson) {
    throw new Error("expected the canvas Atkinson stylesheet");
  }
  setAttr(fonts, "href", `${canvasPath}fonts.css`);
  for (const element of elements(helmet)) {
    if (element !== fonts && element.tagName !== "style") throw new Error(`unsupported helmet element ${element.tagName}`);
    tree.detachNode(element);
    tree.appendChild(head, element);
  }
  tree.detachNode(root);
  tree.insertBefore(body, root, wrapper);
  tree.detachNode(wrapper);

  assertStatic(document);
  return serialize(document);
}
