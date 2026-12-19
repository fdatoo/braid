import type { JSX } from "@solidjs/web";
import { createSignal, omit } from "solid-js";
import {
  Combobox as SdkCombobox, ComboboxContent, ComboboxEmpty, ComboboxInput, ComboboxItem as SdkComboboxItem,
  ComboboxItemIndicator, ComboboxItemText, ComboboxList, ComboboxTrigger, ComboboxValue, createComboboxController,
} from "@ui-sdk/solid/combobox";
import { Icon } from "../icon";

export { ComboboxCreate, ComboboxGroup, ComboboxGroupLabel, ComboboxItemIcon } from "@ui-sdk/solid/combobox";

type Selection<T> = {
  value?: T;
  defaultValue?: T;
  onValueChange?: (value: T) => void;
};

type ComboboxProps = {
  label: string;
  searchPlaceholder?: string;
  emptyMessage?: string;
  itemToLabel?: (value: string) => string;
  disabled?: boolean;
  children: JSX.Element;
} & (({ multiple: true } & Selection<string[]>) | ({ multiple?: false } & Selection<string | null>));

/** A picker with its search field inside the popup, not on the page. */
export function Combobox(props: ComboboxProps) {
  const [trigger, setTrigger] = createSignal<HTMLButtonElement>();
  const [query, setQuery] = createSignal("");
  const controller = createComboboxController();
  let content: HTMLDivElement | undefined;

  function restoreFocus() {
    const button = trigger();
    const active = button?.ownerDocument.activeElement;
    // Don't steal focus if Tab or an outside press focused another control.
    if (active && (active === button?.ownerDocument.body || content?.contains(active))) {
      button?.focus();
    }
  }

  return (
    <SdkCombobox
      {...omit(props, "label", "searchPlaceholder", "emptyMessage", "children")}
      controller={controller} query={query()} onQueryChange={setQuery}
      onOpenChange={(open) => { if (open) setQuery(""); }}
      onOpenChangeComplete={(open) => {
        if (!open) return restoreFocus();
        // Native autofocus usually runs first. This also covers the SDK's
        // fallback when the browser does not support the popup top layer.
        const button = trigger();
        if (button && button.ownerDocument.activeElement === button) controller.focus();
      }}
    >
      <ComboboxTrigger ref={setTrigger} aria-label={props.label} aria-haspopup="listbox" style={{ width: "auto" }}>
        <ComboboxValue>{(state) => state.label || props.label}</ComboboxValue>
        <svg data-slot="combobox-arrow" aria-hidden="true" width="14" height="14" viewBox="0 0 16 16"
          fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"
        >
          <path d="M5 6l3-3 3 3M5 10l3 3 3-3" />
        </svg>
      </ComboboxTrigger>
      <ComboboxContent ref={content} anchor={trigger()} align="start"
        style={{ width: "280px", "max-width": "var(--available-width, calc(100vw - 2rem))", padding: "0 4px 4px" }}
      >
        <ComboboxInput autofocus aria-label={props.label} placeholder={props.searchPlaceholder ?? "Search…"} />
        <ComboboxEmpty>{props.emptyMessage ?? "No matching options."}</ComboboxEmpty>
        <ComboboxList>{props.children}</ComboboxList>
      </ComboboxContent>
    </SdkCombobox>
  );
}

export function ComboboxItem(props: { value: string; label: string; disabled?: boolean; children?: JSX.Element }) {
  return (
    <SdkComboboxItem value={props.value} label={props.label} disabled={props.disabled}>
      {props.children}
      <ComboboxItemText />
      <ComboboxItemIndicator><Icon name="check" size="sm" /></ComboboxItemIndicator>
    </SdkComboboxItem>
  );
}
