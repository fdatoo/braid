import { useShortcutHint } from "@ui-sdk/solid/shortcuts";

type KbdProps = { label: string; keys?: never } | { keys: string; label?: never };

export function Kbd(props: KbdProps) {
  const hint = useShortcutHint(() => props.keys ?? "");
  return <kbd>{props.label ?? hint.text()}</kbd>;
}
