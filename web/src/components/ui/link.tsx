import type { JSX } from "@solidjs/web";

// The SDK supplies links for composite controls. Plain navigation is native.
export function Link(props: { href: string; label?: string; children: JSX.Element }) {
  return <a data-slot="link" href={props.href} aria-label={props.label}>{props.children}</a>;
}
