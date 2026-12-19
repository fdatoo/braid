import type { JSX } from "@solidjs/web";
import { Tabs as SdkTabs, TabsIndicator, TabsList, TabsPanel, TabsTab } from "@ui-sdk/solid/tabs";
import { For, Show } from "solid-js";

type Tab = {
  value: string;
  label: string;
  count?: string | number;
  disabled?: boolean;
  panel: () => JSX.Element;
};

type TabsProps = {
  label: string;
  tabs: readonly Tab[];
  value?: string | null;
  defaultValue?: string | null;
  onValueChange?: (value: string | null) => void;
};

export function Tabs(props: TabsProps) {
  return (
    <SdkTabs value={props.value} defaultValue={props.defaultValue} onValueChange={props.onValueChange}>
      <TabsList aria-label={props.label}>
        <For each={props.tabs}>
          {(tab) => (
            <TabsTab value={tab.value} disabled={tab.disabled}>
              {tab.label}
              <Show when={tab.count != null}><span class="b-count">{tab.count}</span></Show>
            </TabsTab>
          )}
        </For>
        {/* braid.css draws the underline on the selected tab. */}
        <TabsIndicator style={{ position: "absolute" }} />
      </TabsList>
      <For each={props.tabs}>
        {(tab) => <TabsPanel value={tab.value}>{tab.panel()}</TabsPanel>}
      </For>
    </SdkTabs>
  );
}
