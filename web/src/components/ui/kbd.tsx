import { useShortcutHint } from "@ui-sdk/solid/shortcuts";

export function Kbd(props: { keys: string }) {
  const hint = useShortcutHint(() => props.keys);
  return <kbd>{hint.text()}</kbd>;
}
