import type { JSX } from "@solidjs/web";
import { createEffect, omit, useContext } from "solid-js";
import { matchesShortcut } from "@ui-sdk/core/shortcuts";
import { useShortcutHint } from "@ui-sdk/solid/shortcuts";
import {
  Listbox as SdkListbox,
  ListboxGroup,
  ListboxGroupLabel as SdkListboxGroupLabel,
  ListboxItem as SdkListboxItem,
} from "@ui-sdk/solid/listbox";
import { CommandsContext, createCommands, selectListItem } from "../../features/commands/scope";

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
  const commands = useContext(CommandsContext) ?? createCommands();
  const selectionKey = () => commands.shortcutFor(selectListItem)?.[0];
  const hint = useShortcutHint(() => selectionKey()?.split(" ")[0] ?? "");
  let list: HTMLDivElement | undefined;
  let lastHighlighted: string | null = null;
  let binding: ReturnType<ReturnType<typeof createCommands>["registerList"]> | undefined;

  function highlighted() {
    if (!list?.isConnected) return null;
    const id = list.ownerDocument.activeElement === list
      ? list.getAttribute("aria-activedescendant")
      : lastHighlighted;
    const row = id ? list.ownerDocument.getElementById(id) : null;
    return row && list.contains(row) && row.getAttribute("aria-disabled") !== "true" ? row : null;
  }

  // Use the SDK's item press to preserve its selection and range anchor.
  const select = () => highlighted()?.click();
  createEffect(() => props.multiple, (multiple) => {
    if (!multiple) return;
    const registration = commands.registerList({ select, available: () => !!highlighted() });
    binding = registration;
    if (list && list.ownerDocument.activeElement === list) registration.focus();
    return () => {
      binding = undefined;
      registration.dispose();
    };
  });

  const onKeyDown: JSX.EventHandler<HTMLDivElement, KeyboardEvent> = (event) => {
    // Claim the registered shortcut before the SDK listbox's typeahead sees it.
    // The document-level shortcut listener runs too late for this one key.
    const key = selectionKey();
    if (!key || event.target !== list || event.defaultPrevented || event.isComposing || event.keyCode === 229 ||
        !matchesShortcut(event, key)) return;
    event.preventDefault();
    if (!event.repeat) binding?.run();
  };

  return (
    <SdkListbox
      {...omit(props, "label")}
      ref={(node) => { list = node; }}
      aria-label={props.label}
      aria-keyshortcuts={props.multiple && selectionKey() ? hint.ariaKeyshortcuts() : undefined}
      onFocus={(event) => { if (event.target === list) binding?.focus(); }}
      onFocusOut={(event) => {
        // ui-sdk clears the virtual highlight on blur, including when the
        // palette takes focus. Keep the row ID for a palette invocation.
        if (event.target === list) lastHighlighted = list?.getAttribute("aria-activedescendant") ?? null;
      }}
      onKeyDown={props.multiple ? onKeyDown : undefined}
      activation="manual"
      virtualFocus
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
