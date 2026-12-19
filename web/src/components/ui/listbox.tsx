import type { JSX } from "@solidjs/web";
import { omit } from "solid-js";
import {
  Listbox as SdkListbox,
  ListboxGroup,
  ListboxGroupLabel as SdkListboxGroupLabel,
  ListboxItem as SdkListboxItem,
} from "@ui-sdk/solid/listbox";

type Selection<T> = {
  value?: T;
  defaultValue?: T;
  onValueChange?: (value: T) => void;
};

type ListboxProps = {
  label: string;
  children: JSX.Element;
  onHighlight?: (value: string | null) => void;
} & (({ multiple: true } & Selection<string[]>) | ({ multiple?: false } & Selection<string | null>));

export function Listbox(props: ListboxProps) {
  return (
    <SdkListbox
      {...omit(props, "label")}
      aria-label={props.label}
      aria-keyshortcuts={props.multiple ? "X" : undefined}
      onKeyDown={props.multiple ? toggleHighlighted : undefined}
      activation="manual"
      virtualFocus
      render={(part) => <div {...part} class="b-list" />}
    />
  );
}

const toggleHighlighted: JSX.EventHandler<HTMLDivElement, KeyboardEvent> = (event) => {
  const list = event.currentTarget;
  if (event.target !== list || event.defaultPrevented || event.isComposing ||
      event.ctrlKey || event.metaKey || event.altKey || event.key.toLowerCase() !== "x") {
    return;
  }
  event.preventDefault();
  if (event.repeat) return;

  // Use the SDK's existing item press so disabled handling and range anchors
  // work the same way as a normal selection.
  const id = list.getAttribute("aria-activedescendant");
  const row = id && list.ownerDocument.getElementById(id);
  if (row && list.contains(row)) row.click();
};

export function ListboxItem(props: { value: string; label: string; children: JSX.Element; disabled?: boolean }) {
  return <SdkListboxItem {...props} render={(part) => <div {...part} class="b-item" />} />;
}

export function ListboxGroupLabel(props: { children: JSX.Element }) {
  return <SdkListboxGroupLabel render={(part) => <div {...part} class="b-group" />}>{props.children}</SdkListboxGroupLabel>;
}

export { ListboxGroup };
