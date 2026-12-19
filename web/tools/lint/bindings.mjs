import { analyze } from "@typescript-eslint/scope-manager";

export function scriptBindings(program) {
  const references = new Map();
  const manager = analyze(program, { sourceType: program.sourceType, lib: [] });
  for (const scope of manager.scopes) {
    for (const { identifier, resolved, isValueReference } of scope.references) {
      // An unresolved value reference is distinct from a name that is not a reference.
      if (resolved || isValueReference) references.set(identifier, resolved ?? null);
    }
    for (const variable of scope.variables) {
      for (const id of variable.identifiers) references.set(id, variable);
    }
  }
  return references;
}

export function unwrap(node) {
  while (node && ["ChainExpression", "TSAsExpression", "TSTypeAssertion", "TSNonNullExpression",
    "TSSatisfiesExpression"].includes(node.type)) node = node.expression;
  return node;
}

export function constValue(node, bindings) {
  const visited = new Set();
  node = unwrap(node);
  while (node?.type === "Identifier" && !visited.has(node)) {
    visited.add(node);
    const defs = bindings.get(node)?.defs;
    if (defs?.length !== 1) break;
    const [def] = defs;
    if (def.type !== "Variable" || def.parent.kind !== "const" ||
        def.node.id.type !== "Identifier" || !def.node.init) break;
    node = unwrap(def.node.init);
  }
  return node;
}
