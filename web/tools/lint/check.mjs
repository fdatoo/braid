import { posix } from "node:path";
import { parse, tokenize, tokenTypes, ident, walk as walkCss } from "css-tree";
import { parseAst } from "rolldown/parseAst";
import { constValue, scriptBindings, unwrap } from "./bindings.mjs";

const htmlMembers = new Set(["innerHTML", "outerHTML", "insertAdjacentHTML"]);
const browserGlobals = new Set(["window", "self", "globalThis"]);
const colorFunction = /^(?:rgb|hsl)a?$/i;
const hexDigits = /^(?:[\da-f]{3,4}|[\da-f]{6}|[\da-f]{8})$/i;
const scriptLanguages = new Set(["js", "jsx", "ts", "tsx", "mjs", "mts", "cjs", "cts"]);
const classMutators = new Set(["add", "remove", "replace", "toggle"]);
const colorProps = new Set([
  "style", "color", "bgcolor", "fill", "stroke", "stopcolor", "floodcolor", "lightingcolor",
]);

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
  function lintCompound(compound) {
    if (!compound.some((node) => cssAttribute(node) === "data-slot")) return;
    for (const node of compound) {
      if (node.type === "ClassSelector" || cssAttribute(node) === "class") {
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

function cssAttribute(node) {
  if (node.type === "AttributeSelector") return ident.decode(node.name.name);
}

function hexColor(value) {
  return hexDigits.test(ident.decode(value)) ? `#${value}` : undefined;
}

function functionalColor(name) {
  return colorFunction.test(ident.decode(name)) ? `${name}()` : undefined;
}

function lintScript(path, source, lang, report) {
  const program = parseAst(source, { lang, range: true }, path);
  const checkStyles = lang === "tsx" || lang === "jsx";
  const bindings = scriptBindings(program);
  const primitiveImports = new Set();
  const partRefs = new Set();
  const classWrites = [];
  const styledValues = new Set();
  for (const statement of program.body) {
    if (statement.type !== "ImportDeclaration") continue;
    const specifier = statement.source.value;
    const localPath = posix.join(posix.dirname(path), specifier);
    if (/^@ui-sdk\/(?:solid|core)(?:\/|$)/.test(specifier) ||
        (specifier.startsWith(".") && /^src\/components\/ui(?:\/|$)/.test(localPath))) {
      for (const { local } of statement.specifiers) {
        const binding = bindings.get(local);
        if (binding) primitiveImports.add(binding);
      }
    }
  }

  for (const node of scriptNodes(program)) {
    if (node.type === "MemberExpression") {
      const member = memberKey(node, bindings);
      if (htmlMembers.has(member)) {
        report("unsafe-sink", member, node.property.start);
      } else if (isDocumentWriter(member, node.object, bindings)) {
        report("unsafe-sink", `document.${member}`, node.property.start);
      } else if ((member === "eval" || member === "Function") &&
                 browserGlobals.has(unwrap(node.object).name)) {
        report("unsafe-sink", member, node.property.start);
      }
    } else if (node.type === "Identifier" && node.name === "eval" && bindings.get(node) === null) {
      report("unsafe-sink", "eval", node.start);
    } else if (node.type === "CallExpression" || node.type === "NewExpression") {
      let callee = unwrap(node.callee);
      if (callee.type === "SequenceExpression") callee = unwrap(callee.expressions.at(-1));
      if (callee.type === "Identifier" && callee.name === "Function") {
        report("unsafe-sink", callee.name, callee.start);
      }
    } else if (node.type === "VariableDeclarator" || node.type === "AssignmentExpression") {
      const pattern = node.type === "VariableDeclarator" ? node.id : node.left;
      const value = node.type === "VariableDeclarator" ? node.init : node.right;
      if (pattern.type === "ObjectPattern") {
        for (const prop of pattern.properties) {
          if (prop.type !== "Property") continue;
          const name = staticKey(prop.key, prop.computed, bindings);
          if (isDocumentWriter(name, value, bindings)) {
            report("unsafe-sink", `document.${name}`, prop.start);
          }
        }
      }
    } else if (node.type === "Property" || node.type === "JSXAttribute") {
      const name = node.type === "Property"
        ? staticKey(node.key, node.computed, bindings)
        : jsxAttribute(node.name);
      if (htmlMembers.has(name)) report("unsafe-sink", name, node.start);
    } else if (node.type === "JSXOpeningElement") {
      const props = [...jsxProps(node, bindings)];
      const part = isPartTag(node.name, bindings, primitiveImports) ||
        props.some(({ name }) => name === "data-slot");
      for (const { name, value, offset } of props) {
        if (isColorProp(name)) lintStyleValue(value, bindings, styledValues, report);
        if (!part) continue;
        if (name === "ref") {
          const ref = unwrap(value);
          const binding = bindings.get(ref?.params?.[0] ?? ref);
          if (binding) partRefs.add(binding);
        } else if (name === "class" || name === "classList" || name === "className") {
          report("part-class", name, offset);
        }
      }
    }
    const write = classMutation(node, bindings);
    if (write) classWrites.push(write);
    if (checkStyles) {
      const value = styleMutationValue(node, bindings);
      if (value) lintStyleValue(value, bindings, styledValues, report);
    }
  }

  // Refs can be declared by JSX that appears after the code that uses them.
  for (const { receiver, name, offset } of classWrites) {
    if (isPartRef(receiver, bindings, partRefs)) {
      report("part-class", name, offset);
    }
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

function staticKey(node, computed, bindings) {
  node = unwrap(node);
  if (!computed && node?.type === "Identifier") return node.name;
  if (computed) node = constValue(node, bindings);
  if (node?.type === "Literal" && typeof node.value === "string") return node.value;
  if (node?.type === "TemplateLiteral" && node.expressions.length === 0) {
    return node.quasis[0].value.cooked;
  }
}

function memberKey(node, bindings) {
  if (node?.type === "MemberExpression") return staticKey(node.property, node.computed, bindings);
}

function isDocumentWriter(name, receiver, bindings) {
  if (name !== "write" && name !== "writeln") return false;
  const node = constValue(receiver, bindings);
  if (node?.type === "Identifier") return node.name === "document";
  return ["document", "contentDocument", "ownerDocument"].includes(memberKey(node, bindings));
}

function jsxAttribute(name) {
  if (name.type !== "JSXNamespacedName") return name.name;
  return name.namespace.name === "class" ? "class" : name.name.name;
}

function isPartTag(tag, bindings, primitiveImports) {
  while (tag.type === "JSXMemberExpression") tag = tag.object;
  return primitiveImports.has(bindings.get(tag));
}

function classMutation(node, bindings) {
  if (node.type === "AssignmentExpression") {
    const target = unwrap(node.left);
    if (memberKey(target, bindings) === "className") {
      return { receiver: target.object, name: "className", offset: target.property.start };
    }
  } else if (node.type === "CallExpression") {
    const callee = unwrap(node.callee);
    const method = memberKey(callee, bindings);
    if (method === "setAttribute" &&
        staticKey(node.arguments[0], true, bindings)?.toLowerCase() === "class") {
      return { receiver: callee.object, name: "class", offset: node.arguments[0].start };
    }
    if (classMutators.has(method)) {
      const list = constValue(callee.object, bindings);
      if (memberKey(list, bindings) === "classList") {
        return { receiver: list.object, name: "classList", offset: callee.property.start };
      }
    }
  }
}

function isPartRef(expression, bindings, partRefs) {
  if (partRefs.has(bindings.get(unwrap(expression)))) return true;
  const node = constValue(expression, bindings);
  if (partRefs.has(bindings.get(node))) return true;
  if (node?.type !== "CallExpression" ||
      !["querySelector", "closest"].includes(memberKey(node.callee, bindings))) {
    return false;
  }
  const selector = staticKey(node.arguments[0], true, bindings);
  if (selector === undefined) return false;
  try {
    const alternatives = parse(selector, { context: "selectorList" }).children;
    return alternatives.some(({ children }) => {
      // An ancestor slot does not make the selected descendant a part.
      for (let item = children.tail; item && item.data.type !== "Combinator"; item = item.prev) {
        if (cssAttribute(item.data) === "data-slot") return true;
      }
      return false;
    });
  } catch {
    return false;
  }
}

function* jsxProps(element, bindings) {
  for (const attr of element.attributes) {
    if (attr.type === "JSXAttribute") {
      const value = attr.value?.type === "JSXExpressionContainer" ? attr.value.expression : attr.value;
      yield { name: jsxAttribute(attr.name), value, offset: attr.start };
    } else {
      for (const prop of objectProps(attr.argument, bindings, new Set())) {
        yield { name: staticKey(prop.key, prop.computed, bindings), value: prop.value, offset: attr.start };
      }
    }
  }
}

function* objectProps(expression, bindings, visited) {
  const node = constValue(expression, bindings);
  if (node?.type !== "ObjectExpression" || visited.has(node)) return;
  visited.add(node);
  for (const prop of node.properties) {
    if (prop.type === "SpreadElement") {
      yield* objectProps(prop.argument, bindings, visited);
    } else if (prop.type === "Property") {
      yield prop;
    }
  }
}

function isColorProp(name) {
  return colorProps.has(name?.toLowerCase().replaceAll("-", ""));
}

function styleMutationValue(node, bindings) {
  if (node.type === "AssignmentExpression") {
    const target = unwrap(node.left);
    if (target.type === "MemberExpression" &&
        (memberKey(target, bindings) === "style" ||
         memberKey(unwrap(target.object), bindings) === "style")) {
      return node.right;
    }
  } else if (node.type === "CallExpression") {
    const callee = unwrap(node.callee);
    const name = memberKey(callee, bindings);
    if ((name === "setProperty" && memberKey(unwrap(callee.object), bindings) === "style") ||
        (name === "setAttribute" && isColorProp(staticKey(node.arguments[0], true, bindings)))) {
      return node.arguments[1];
    }
  }
}

function lintStyleValue(expression, bindings, visited, report) {
  const node = constValue(expression, bindings);
  if (!node || visited.has(node)) return;
  visited.add(node);
  const visit = (child) => lintStyleValue(child, bindings, visited, report);
  if (node.type === "TemplateLiteral") {
    for (const part of node.quasis) checkColors(part.value.cooked, part.start, report);
    for (const child of node.expressions) visit(child);
  } else if (node.type === "Literal") {
    checkColors(node.value, node.start, report);
  } else if (node.type === "ObjectExpression") {
    for (const prop of objectProps(node, bindings, new Set())) visit(prop.value);
  } else if (node.type === "CallExpression") {
    for (const argument of node.arguments) visit(argument);
  } else if (node.type === "ArrayExpression") {
    for (const item of node.elements) visit(item);
  } else if (node.type === "MemberExpression" && node.computed) {
    const array = constValue(node.object, bindings);
    const index = constValue(node.property, bindings);
    if (array?.type === "ArrayExpression" && index?.type === "Literal" &&
        Number.isInteger(index.value) && index.value >= 0 &&
        !array.elements.some((item) => item?.type === "SpreadElement")) {
      visit(array.elements[index.value]);
    }
  } else if (node.type === "ConditionalExpression") {
    visit(node.consequent);
    visit(node.alternate);
  } else if (node.type === "LogicalExpression") {
    if (node.operator !== "&&") visit(node.left);
    visit(node.right);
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
