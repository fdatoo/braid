import { flush } from "solid-js";
import { expect, test, vi } from "vitest";
import { createCommandRegistry, enabledShortcut, type Command } from "./registry";

const command = (id: string, scope: Command["scope"], ...shortcut: Command["shortcut"]): Command => ({
  id, scope, shortcut, label: id, run: vi.fn(),
});

test("overlapping scopes reject duplicate bindings regardless of modifier spelling or order", () => {
  const registry = createCommandRegistry();
  const global = command("global", "global", "mod+shift+k");
  registry.register(global);

  expect(() => registry.register(command("diff", "diff", "shift+control+k"))).toThrow(/global.*diff/);
  expect(() => registry.register(command("list", "list", "shift+command+k"))).toThrow(/global.*list/);
  flush();
  expect(registry.entries()).toEqual([global]);
});

test("a sequence cannot shadow a shorter shortcut, but can share a prefix", () => {
  const registry = createCommandRegistry();
  registry.register(command("queue", "global", "g", "q"));
  registry.register(command("issues", "list", "g", "i"));
  expect(() => registry.register(command("go", "pull-request", "g"))).toThrow(/queue.*go/);
  expect(() => registry.register(command("queue-again", "diff", "g", "q", "a"))).toThrow(/queue.*queue-again/);
});

test("scope cleanup permits reuse and a rejected registration leaves no commands behind", () => {
  const registry = createCommandRegistry();
  const unmount = registry.register(command("select", "list", "x shift+x"));
  const request = command("request", "pull-request", "shift+x");
  expect(() => registry.register(command("approve", "pull-request", "a"), request)).toThrow(/select.*request/);
  flush();
  expect(registry.entries().map(({ id }) => id)).toEqual(["select"]);
  unmount();
  registry.register(request);
  expect(registry.run("select")).toBe(false);
  expect(registry.run("request")).toBe(true);
  expect(request.run).toHaveBeenCalledOnce();
});

test("duplicate IDs are rejected even when the shortcuts differ", () => {
  const registry = createCommandRegistry();
  registry.register(command("save", "session", "mod+s"));
  expect(() => registry.register(command("save", "diff", "mod+d"))).toThrow(/save/);
});

test("the help shortcut and its shifted physical key cannot both be assigned", () => {
  const registry = createCommandRegistry();
  registry.register(command("help", "global", "?"));
  expect(() => registry.register(command("insert", "session", "shift+/"))).toThrow(/help.*insert/);
});

test("the device can disable printable chords and prefixes without removing modified bindings", () => {
  expect(enabledShortcut(["?"], false)).toBeUndefined();
  expect(enabledShortcut(["x shift+x"], false)).toBeUndefined();
  expect(enabledShortcut(["g", "q"], false)).toBeUndefined();
  expect(enabledShortcut(["x mod+x"], false)).toEqual(["mod+x"]);
  expect(enabledShortcut(["mod+k"], false)).toEqual(["mod+k"]);
  expect(enabledShortcut(["g", "q"], true)).toEqual(["g", "q"]);
});
