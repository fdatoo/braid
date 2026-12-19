import { createEffect } from "solid-js";
import { CommandDialogButton } from "../commands";

export function PageHeader(props: { title: string }) {
  createEffect(() => props.title, (title) => {
    document.title = `${title} | Braid`;
  });

  return (
    <header class="b-header">
      <h1 class="b-h3">{props.title}</h1>
      <div class="b-spacer b-row" style={{ "flex-wrap": "wrap" }}>
        <CommandDialogButton dialog="menu" />
        <CommandDialogButton dialog="help" />
      </div>
    </header>
  );
}
