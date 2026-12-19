import type { JSX } from "@solidjs/web";

export function Kbd(props: { children: JSX.Element }) {
  return <kbd>{props.children}</kbd>;
}
