import { usePreference } from "@ui-sdk/solid/preferences";
import { useShortcut, useShortcutHint } from "@ui-sdk/solid/shortcuts";
import { Show, type ParentProps } from "solid-js";
import { Icon } from "../../components/icon";
import { Kbd } from "../../components/kbd";
import { Checkbox } from "../../components/ui/checkbox";
import {
  createDialogController,
  Dialog,
  DialogClose,
  DialogContent,
  DialogTitle,
  DialogTrigger,
} from "../../components/ui/dialog";
import { singleKeyShortcuts } from "./preferences";

const help = { keys: "?", label: "Open keyboard shortcuts" } as const;

export function ShortcutsDialog(props: ParentProps) {
  const controller = createDialogController();
  const shortcuts = usePreference(singleKeyShortcuts);
  const enabled = () => shortcuts().value === "on";

  useShortcut(
    () => enabled() ? help.keys : null,
    (event) => { controller.setOpen(true, { reason: "shortcut", event }); },
    { description: help.label, allowInInput: false },
  );

  return (
    <Dialog controller={controller}>
      {props.children}
      <DialogContent initialFocus='[data-slot="dialog-close"]'>
        <div class="b-dialog-head">
          <DialogTitle>Keyboard shortcuts</DialogTitle>
          <div class="b-spacer">
            <DialogClose data-variant="ghost" data-size="sm" aria-label="Close">
              <Icon name="close" />
            </DialogClose>
          </div>
        </div>
        <div class="b-dialog-body">
          <Checkbox
            label="Single-key shortcuts"
            checked={enabled()}
            onCheckedChange={(checked) => singleKeyShortcuts.set(checked === true ? "on" : "off")}
          />
          <Show when={enabled()}>
            <div class="b-prop"><span>{help.label}</span><Kbd keys={help.keys} /></div>
          </Show>
        </div>
      </DialogContent>
    </Dialog>
  );
}

export function ShortcutsTrigger() {
  const shortcuts = usePreference(singleKeyShortcuts);
  const hint = useShortcutHint(help.keys);

  return (
    <DialogTrigger
      data-variant="ghost"
      data-size="sm"
      aria-keyshortcuts={shortcuts().value === "on" ? hint.ariaKeyshortcuts() : undefined}
    >
      Keyboard shortcuts
    </DialogTrigger>
  );
}
