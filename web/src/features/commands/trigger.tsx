import { useShortcutHint } from "@ui-sdk/solid/shortcuts";
import { Kbd } from "../../components/kbd";
import { Button } from "../../components/ui/button";
import { commandDialogs } from "./registry";
import { useCommands } from "./scope";

export function CommandDialogButton(props: { dialog: keyof typeof commandDialogs }) {
  const commands = useCommands();
  const command = () => commandDialogs[props.dialog];
  const hint = useShortcutHint(() => commands.shortcutFor(command())?.[0] ?? "");
  return (
    <Button
      variant="ghost"
      size="sm"
      aria-haspopup="dialog"
      aria-keyshortcuts={hint.ariaKeyshortcuts() || undefined}
      onClick={() => { commands.run(command().id); }}
    >
      {command().label}
      <span aria-hidden="true"><Kbd command={command().id} /></span>
    </Button>
  );
}
