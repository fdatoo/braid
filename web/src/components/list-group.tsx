import type { JSX } from "@solidjs/web";
import { ListboxGroup, ListboxGroupLabel } from "./ui/listbox";

export function ListGroup(props: { title: string; count: number; icon?: JSX.Element; children: JSX.Element }) {
  return (
    <ListboxGroup>
      <ListboxGroupLabel>
        {props.icon}
        {props.title}
        <span class="b-count" aria-hidden="true">{props.count}</span>
      </ListboxGroupLabel>
      {props.children}
    </ListboxGroup>
  );
}
