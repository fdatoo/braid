import { ariaKeyshortcuts } from "@ui-sdk/solid/shortcuts";
import { createSignal } from "solid-js";

export const scopeLabels = {
  global: "Everywhere",
  list: "Lists",
  "pull-request": "Pull request",
  diff: "Diff",
  session: "Session",
};

export type CommandScope = keyof typeof scopeLabels;

export type Command = {
  id: string;
  label: string;
  scope: CommandScope;
  // Each element is one stroke in order. Within a stroke, ui-sdk accepts aliases
  // separated by spaces (such as "x shift+x").
  shortcut: readonly [string, ...string[]];
  run: () => void;
  disabled?: () => boolean;
  // A widget can claim a key before its own typeahead, using the same command.
  local?: true;
};

export const commandDialogs = {
  menu: { id: "command-menu", label: "Command menu", shortcut: ["mod+k"] },
  help: { id: "keyboard-shortcuts", label: "Keyboard shortcuts", shortcut: ["?"] },
} as const;

export function enabledShortcut(shortcut: Command["shortcut"], singleKeys: boolean): Command["shortcut"] | undefined {
  if (singleKeys) return shortcut;
  // Shift can be required to type a character, so it is not a way to opt
  // back into a single-character shortcut. Apply the same rule to prefixes.
  const first = shortcut[0].split(/\s+/).filter((key) =>
    !/^(?:Shift\+)?\S$/u.test(ariaKeyshortcuts(key, false)),
  ).join(" ");
  if (!first) return undefined;
  return first === shortcut[0] ? shortcut : [first, ...shortcut.slice(1)];
}

const shiftedPunctuation: Partial<Record<string, string>> = {
  ",": "<", ".": ">", "/": "?", ";": ":", "'": '"', "[": "{", "]": "}",
  "-": "_", "=": "+", "`": "~", "\\": "|",
};

function chordSet(stroke: string, apple: boolean) {
  return ariaKeyshortcuts(stroke, apple).split(" ").flatMap((chord) => {
    const parts = chord.split("+");
    const key = parts.pop()!;
    const canonical = [parts.sort().join("+") + ":" + key];
    // A glyph and its shifted physical key can match the same keydown.
    const shifted = shiftedPunctuation[key];
    const glyph = Object.values(shiftedPunctuation).includes(key);
    if (parts.includes("Shift") && (shifted || glyph)) {
      canonical.push(parts.filter((mod) => mod !== "Shift").join("+") + ":" + (shifted ?? key));
    }
    return canonical;
  });
}

function shortcutsConflict(a: Command["shortcut"], b: Command["shortcut"]) {
  const length = Math.min(a.length, b.length);
  return [false, true].some((apple) => a.slice(0, length).every((stroke, i) => {
    const other = chordSet(b[i], apple);
    return chordSet(stroke, apple).some((chord) => other.includes(chord));
  }));
}

export function createCommandRegistry() {
  const [entries, setEntries] = createSignal<readonly Command[]>([]);
  // Solid batches the published snapshot. Validate each registration against
  // the live set, including other mounts in the same batch.
  let live: readonly Command[] = [];
  const get = (id: string) => entries().find((entry) => entry.id === id);

  return {
    entries,
    get,
    run(id: string) {
      const entry = live.find((entry) => entry.id === id);
      if (!entry || entry.disabled?.()) return false;
      entry.run();
      return true;
    },
    // Live registrations are the active scopes. Reject exact and prefix
    // conflicts across all co-mounted scopes rather than letting mount order win.
    register(...commands: readonly Command[]) {
      const next = [...live];
      for (const command of commands) {
        for (const existing of next) {
          if (existing.id === command.id) throw new Error(`Duplicate command ID: ${command.id}`);
          if (shortcutsConflict(existing.shortcut, command.shortcut)) {
            throw new Error(`Shortcut conflict: ${existing.id} (${existing.scope}) and ${command.id} (${command.scope})`);
          }
        }
        next.push(command);
      }
      live = next;
      setEntries(live);
      let mounted = true;
      return () => {
        if (!mounted) return;
        mounted = false;
        live = live.filter((entry) => !commands.includes(entry));
        setEntries(live);
      };
    },
  };
}
