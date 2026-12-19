import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";

type Tone = "accent" | "success" | "warning" | "danger" | "info";

export function Badge(props: { tone?: Tone; children: JSX.Element }) {
  return <span class="b-badge" data-tone={props.tone}>{props.children}</span>;
}

export function Pill(props: { tone?: Tone; children: JSX.Element }) {
  return (
    <span class="b-pill">
      <Show when={props.tone}>{(tone) => (
        <span class="b-dot" style={{ background: `var(--b-${tone()})` }} aria-hidden="true" />
      )}</Show>
      {props.children}
    </span>
  );
}
