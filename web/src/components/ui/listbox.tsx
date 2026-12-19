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
    <SdkListbox {...omit(props, "label")} aria-label={props.label} activation="manual" virtualFocus
      render={(part) => <div {...part} class="b-list" />}
    />
  );
}

export function ListboxItem(props: { value: string; label: string; children: JSX.Element; disabled?: boolean }) {
  return <SdkListboxItem {...props} render={(part) => <div {...part} class="b-item" />} />;
}

export function ListboxGroupLabel(props: { children: JSX.Element }) {
  return <SdkListboxGroupLabel render={(part) => <div {...part} class="b-group" />}>{props.children}</SdkListboxGroupLabel>;
}

export { ListboxGroup };
