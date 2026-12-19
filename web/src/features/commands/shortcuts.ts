import { matchesShortcut } from "@ui-sdk/core/shortcuts";
import { registerShortcut } from "@ui-sdk/solid/shortcuts";
import { createEffect } from "solid-js";
import type { Command } from "./registry";
import { useCommands } from "./scope";

const sequenceTimeoutMs = 1_000;

type Prefix = {
  candidates: readonly Command[];
  next: number;
};

/** Bind the live registry, leaving text entry and modal keyboard ownership to ui-sdk. */
export function useShortcut() {
  const registry = useCommands();
  let prefix: Prefix | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let interrupted: ReturnType<typeof setTimeout> | undefined;
  const reset = () => {
    clearTimeout(timer);
    clearTimeout(interrupted);
    prefix = undefined;
  };
  const candidates = () => {
    return registry.entries().flatMap((command) => {
      if (command.local || command.disabled?.() || (prefix && !prefix.candidates.includes(command))) return [];
      const shortcut = registry.shortcutFor(command);
      return shortcut ? [{ command, shortcut }] : [];
    });
  };
  const next = () => prefix?.next ?? 0;

  createEffect(() => 0, () => {
    // Read the binding at event time: a captured keydown can cancel the prefix
    // before ui-sdk sees the same event in the bubble phase.
    const unbind = registerShortcut(
      () => [...new Set(candidates().map((command) => command.shortcut[next()]))].join(" "),
      (event) => {
        const position = next();
        const matching = candidates().filter((command) => matchesShortcut(event, command.shortcut[position]));
        reset();
        const complete = matching.find((entry) => entry.shortcut.length === position + 1);
        if (complete) {
          registry.run(complete.command.id);
        } else if (matching.length) {
          prefix = { candidates: matching.map(({ command }) => command), next: position + 1 };
          timer = setTimeout(reset, sequenceTimeoutMs);
        }
      },
      { allowInInput: false },
    );
    const cancelInterrupted = (event: KeyboardEvent) => {
      const pending = prefix;
      if (!pending || event.repeat || ["Shift", "Alt", "Control", "Meta"].includes(event.key)) return;
      if (!candidates().some((command) => matchesShortcut(event, command.shortcut[pending.next]))) {
        reset();
      } else {
        // If a focused widget consumes this stroke, do not keep a stale prefix.
        interrupted = setTimeout(() => {
          if (prefix === pending) reset();
        }, 0);
      }
    };
    document.addEventListener("keydown", cancelInterrupted, true);
    document.addEventListener("focusin", reset);
    window.addEventListener("blur", reset);
    return () => {
      unbind();
      reset();
      document.removeEventListener("keydown", cancelInterrupted, true);
      document.removeEventListener("focusin", reset);
      window.removeEventListener("blur", reset);
    };
  });
}
