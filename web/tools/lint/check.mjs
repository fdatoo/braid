import { posix } from "node:path";
import { parse, tokenize, tokenTypes, ident, walk as walkCss } from "css-tree";
import { parseAst } from "rolldown/parseAst";

const htmlMembers = new Set(["innerHTML", "outerHTML", "insertAdjacentHTML"]);
const browserGlobals = new Set(["window", "self", "globalThis"]);
const colorFunction = /^(?:rgb|hsl)a?$/i;
const hexDigits = /^(?:[\da-f]{3,4}|[\da-f]{6}|[\da-f]{8})$/i;
const scriptLanguages = new Set(["js", "jsx", "ts", "tsx", "mjs", "mts", "cjs", "cts"]);

export function isSourceFile(path) {
  const extension = posix.extname(path).slice(1);
  return extension === "css" || scriptLanguages.has(extension);
}

export function lintSource(path, source) {
  const findings = [];
  const report = (rule, subject, offset) => findings.push({ rule, subject, offset });
  const extension = posix.extname(path).slice(1);
  if (extension === "css") {
    lintCss(path, source, report);
  } else {
    const lang = /^[cm][jt]s$/.test(extension) ? extension.slice(1) : extension;
    lintScript(path, source, lang, report);
  }
  return findings.sort((a, b) => a.offset - b.offset);
}

function lintCss(path, source, report) {
  const comments = [];
  const sheet = parse(source, {
    positions: true,
    parseCustomProperty: true,
    onComment: (text, loc) => comments.push({ text, loc }),
    onParseError: (error) => { throw error; },
  });
  // A marker inside a rule is not a section boundary.
  const sections = comments.filter(({ loc }) => !sheet.children.some(({ loc: child }) =>
    child.start.offset <= loc.start.offset && loc.end.offset <= child.end.offset,
  ));
  const starts = sections.filter(({ text }) => /^\s*-+ 1\. Tokens -+\s*$/.test(text));
  const ends = sections.filter(({ text }) => /^\s*-+ 2\. Base -+\s*$/.test(text));
  const inTokens = ({ start, end }) =>
    path === "src/styles/braid.css" && starts.length === 1 && ends.length === 1 &&
    start.offset >= starts[0].loc.end.offset && end.offset <= ends[0].loc.start.offset;

  walkCss(sheet, (node) => {
    if (node.type === "Selector") lintSelector(node, source, report);
    const subject = node.type === "Hash" ? hexColor(node.value)
      : node.type === "Function" ? functionalColor(node.name)
      : undefined;
    if (subject && !inTokens(node.loc)) {
      report("literal-color", subject, node.loc.start.offset);
    }
  });
}

function lintSelector(selector, source, report) {
  const attr = (node) => node.type === "AttributeSelector" && ident.decode(node.name.name);
  function lintCompound(compound) {
    if (!compound.some((node) => attr(node) === "data-slot")) return;
    for (const node of compound) {
      if (node.type === "ClassSelector" || attr(node) === "class") {
        const { start, end } = node.loc;
        report("part-class", source.slice(start.offset, end.offset), start.offset);
      }
    }
  }

  let compound = [];
  for (const node of selector.children) {
    if (node.type === "Combinator") {
      lintCompound(compound);
      compound = [];
    } else {
      compound.push(node);
    }
  }
  lintCompound(compound);
}

function hexColor(value) {
  return hexDigits.test(ident.decode(value)) ? `#${value}` : undefined;
}

function functionalColor(name) {
  return colorFunction.test(ident.decode(name)) ? `${name}()` : undefined;
}

function lintScript(path, source, lang, report) {
  const program = parseAst(source, { lang }, path);
  const primitiveImports = new Set();
  const urlValues = new Set();
  for (const statement of program.body) {
    if (statement.type !== "ImportDeclaration") continue;
    const specifier = statement.source.value;
    const localPath = posix.join(posix.dirname(path), specifier);
    if (/^@ui-sdk\/(?:solid|core)(?:\/|$)/.test(specifier) ||
        (specifier.startsWith(".") && /^src\/components\/ui(?:\/|$)/.test(localPath))) {
      for (const { local } of statement.specifiers) primitiveImports.add(local.name);
    }
  }

  for (const node of scriptNodes(program)) {
    if (node.type === "MemberExpression") {
      const member = staticKey(node.property, node.computed);
      if (htmlMembers.has(member)) {
        report("unsafe-sink", member, node.property.start);
      } else if ((member === "write" || member === "writeln") && isDocument(node.object)) {
        report("unsafe-sink", `document.${member}`, node.property.start);
      } else if ((member === "eval" || member === "Function") &&
                 browserGlobals.has(unwrap(node.object).name)) {
        report("unsafe-sink", member, node.property.start);
      }
    } else if (node.type === "CallExpression" || node.type === "NewExpression") {
      let callee = unwrap(node.callee);
      if (callee.type === "SequenceExpression") callee = unwrap(callee.expressions.at(-1));
      if (callee.type === "Identifier" && (callee.name === "eval" || callee.name === "Function")) {
        report("unsafe-sink", callee.name, callee.start);
      }
    } else if (node.type === "Property" || node.type === "JSXAttribute") {
      const name = node.type === "Property"
        ? staticKey(node.key, node.computed)
        : jsxAttribute(node.name);
      if (htmlMembers.has(name)) report("unsafe-sink", name, node.start);
      if (node.type === "JSXAttribute" && (name === "href" || name === "src")) {
        // Fragment references are IDs, not colors.
        const value = node.value?.type === "JSXExpressionContainer" ? node.value.expression : node.value;
        if (value) urlValues.add(unwrap(value));
      }
    } else if (node.type === "JSXOpeningElement") {
      lintPartClasses(node, primitiveImports, report);
    }

    if (lang === "tsx" || lang === "jsx") lintJsxColors(node, urlValues, report);
  }
}

function* scriptNodes(node) {
  yield node;
  for (const child of Object.values(node)) {
    if (Array.isArray(child)) {
      for (const item of child) {
        if (item?.type) yield* scriptNodes(item);
      }
    } else if (child?.type) {
      yield* scriptNodes(child);
    }
  }
}

function unwrap(node) {
  while (["ChainExpression", "TSAsExpression", "TSTypeAssertion", "TSNonNullExpression",
    "TSSatisfiesExpression"].includes(node.type)) node = node.expression;
  return node;
}

function staticKey(node, computed) {
  node = unwrap(node);
  if (!computed && node.type === "Identifier") return node.name;
  if (node.type === "Literal" && typeof node.value === "string") return node.value;
  if (node.type === "TemplateLiteral" && node.expressions.length === 0) {
    return node.quasis[0].value.cooked;
  }
}

function isDocument(node) {
  node = unwrap(node);
  if (node.type === "Identifier") return node.name === "document";
  if (node.type !== "MemberExpression") return false;
  return ["document", "contentDocument", "ownerDocument"].includes(
    staticKey(node.property, node.computed),
  );
}

function jsxAttribute(name) {
  if (name.type !== "JSXNamespacedName") return name.name;
  return name.namespace.name === "class" ? "class" : name.name.name;
}

function lintPartClasses(element, primitiveImports, report) {
  let tag = element.name;
  while (tag.type === "JSXMemberExpression") tag = tag.object;
  if (!primitiveImports.has(tag.name) && !element.attributes.some((attr) =>
    attr.type === "JSXAttribute" && jsxAttribute(attr.name) === "data-slot",
  )) return;

  function check(name, offset) {
    if (name === "class" || name === "classList" || name === "className") {
      report("part-class", name, offset);
    }
  }
  for (const attr of element.attributes) {
    if (attr.type === "JSXAttribute") {
      check(jsxAttribute(attr.name), attr.start);
    } else {
      const argument = unwrap(attr.argument);
      if (argument.type !== "ObjectExpression") continue;
      for (const prop of argument.properties) {
        if (prop.type === "Property") check(staticKey(prop.key, prop.computed), prop.start);
      }
    }
  }
}

function lintJsxColors(node, urlValues, report) {
  if (urlValues.has(node)) return;
  if (node.type === "TemplateLiteral") {
    for (const part of node.quasis) checkColors(part.value.cooked, part.start, report);
  } else if (node.type === "Literal") {
    checkColors(node.value, node.start, report);
  }
}

function checkColors(value, offset, report) {
  if (typeof value !== "string") return;
  tokenize(value, (type, start, end) => {
    const subject = type === tokenTypes.Hash ? hexColor(value.slice(start + 1, end))
      : type === tokenTypes.Function ? functionalColor(value.slice(start, end - 1))
      : undefined;
    if (subject) report("literal-color", subject, offset);
  });
}
