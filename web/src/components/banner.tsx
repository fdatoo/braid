import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";

export function Banner(props: {
  tone?: "warning" | "danger" | "info" | "accent";
  layout?: "flat" | "card";
  title?: string;
  icon?: JSX.Element;
  action?: JSX.Element;
  children?: JSX.Element;
}) {
  return (
    <div class={props.layout === "flat" ? "b-banner flat" : "b-banner"}
      data-tone={props.tone} role={props.tone === "danger" ? "alert" : "status"}
    >
      {props.icon}
      <span>
        <Show when={props.title}><strong style={{ "font-weight": 500 }}>{props.title}</strong>{" "}</Show>
        <span class="b-muted">{props.children}</span>
      </span>
      <Show when={props.action}><span class="b-spacer">{props.action}</span></Show>
    </div>
  );
}
