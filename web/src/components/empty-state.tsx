import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";

export function EmptyState(props: { title: string; icon?: JSX.Element; actions?: JSX.Element; children?: JSX.Element }) {
  return (
    <div class="b-empty">
      <Show when={props.icon}><div class="b-empty-art" aria-hidden="true">{props.icon}</div></Show>
      <h2>{props.title}</h2>
      <Show when={props.children}><p>{props.children}</p></Show>
      <Show when={props.actions}><div class="b-row">{props.actions}</div></Show>
    </div>
  );
}
