import { createEffect } from "solid-js";
import { ShortcutsTrigger } from "./shortcuts-dialog";

export function PageHeader(props: { title: string }) {
  createEffect(() => props.title, (title) => {
    document.title = `${title} | Braid`;
  });

  return (
    <header class="b-header">
      <h1 class="b-h3">{props.title}</h1>
      <div class="b-spacer">
        <ShortcutsTrigger />
      </div>
    </header>
  );
}
