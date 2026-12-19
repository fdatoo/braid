import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";
import { ListboxItem } from "./ui/listbox";

type ListRowProps = {
  value: string;
  title: string;
  idText?: string;
  leading?: JSX.Element;
  status?: JSX.Element;
  meta?: JSX.Element;
  disabled?: boolean;
};

// An option has no interactive descendants. Put row actions outside the listbox.
export function ListRow(props: ListRowProps) {
  return (
    <ListboxItem value={props.value} label={props.title} disabled={props.disabled}>
      {props.leading}
      <Show when={props.idText}><span class="b-id">{props.idText}</span></Show>
      {props.status}
      <span class="b-title">{props.title}</span>
      <Show when={props.meta}><span class="b-meta">{props.meta}</span></Show>
    </ListboxItem>
  );
}
