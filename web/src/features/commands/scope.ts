import { createContext, createEffect, createSignal, useContext } from "solid-js";
import { createCommandRegistry, enabledShortcut, type Command, type CommandScope } from "./registry";

type ListSelection = {
  select: () => void;
  available: () => boolean;
};

export const selectListItem = {
  id: "select-list-item",
  label: "Toggle highlighted list item",
  scope: "list",
  shortcut: ["x shift+x"],
  local: true,
} as const satisfies Omit<Command, "run">;

export function createCommands(singleKeys = () => true) {
  const registry = createCommandRegistry();
  // ui-sdk can restore DOM focus during a render. Record that focus event
  // synchronously so the next keyboard or palette action targets that list.
  const [currentList, setCurrentList] = createSignal<ListSelection | undefined>(undefined, { ownedWrite: true });
  let listCount = 0;
  let unregisterSelection: (() => void) | undefined;
  return {
    ...registry,
    shortcutFor: (command: Pick<Command, "shortcut">) => enabledShortcut(command.shortcut, singleKeys()),
    registerList(list: ListSelection) {
      if (listCount === 0) {
        unregisterSelection = registry.register({
          ...selectListItem,
          disabled: () => !currentList()?.available(),
          run: () => currentList()?.select(),
        });
      }
      listCount++;
      return {
        focus: () => setCurrentList(list),
        run: () => registry.run(selectListItem.id),
        dispose() {
          if (currentList() === list) setCurrentList(undefined);
          if (--listCount === 0) unregisterSelection?.();
        },
      };
    },
  };
}

export const CommandsContext = createContext<ReturnType<typeof createCommands> | null>(null);

export function useCommands() {
  const commands = useContext(CommandsContext);
  if (!commands) throw new Error("Commands require a CommandsProvider");
  return commands;
}

/** Make this subject's commands active until its route or panel unmounts. */
export function useCommandScope(scope: CommandScope, commands: readonly Omit<Command, "scope" | "local">[]) {
  const registry = useCommands();
  createEffect(() => scope, () => registry.register(...commands.map((command) => ({ ...command, scope }))));
}
