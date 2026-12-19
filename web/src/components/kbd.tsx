import { useShortcutHint } from "@ui-sdk/solid/shortcuts";
import { For } from "solid-js";
import { useCommands } from "../features/commands/scope";

type KbdProps =
  | { label: string; keys?: never; command?: never }
  | { keys: string; label?: never; command?: never }
  | { command: string; keys?: never; label?: never };

export function Kbd(props: KbdProps) {
  if (props.command !== undefined) {
    const commands = useCommands();
    const shortcut = () => {
      const command = commands.get(props.command ?? "");
      return command && commands.shortcutFor(command);
    };
    return <For each={shortcut()}>{(keys) => <Kbd keys={keys} />}</For>;
  }
  const hint = useShortcutHint(() => props.keys ?? "");
  return <kbd>{props.label ?? hint.text()}</kbd>;
}
