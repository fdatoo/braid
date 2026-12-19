import {
  Tree as SdkTree, TreeItem, TreeItemIndicator, TreeItemLabel, visibleTreeRows,
} from "@ui-sdk/solid/tree";
import { createMemo, createSignal, For, Show } from "solid-js";
import { ControlIcon } from "./control-icon";

export type TreeNode = {
  value: string;
  label: string;
  disabled?: boolean;
  children?: TreeNode[];
};

type TreeProps = {
  label: string;
  items: TreeNode[];
  value?: string | null;
  defaultValue?: string | null;
  onValueChange?: (value: string | null) => void;
  defaultExpanded?: string[];
  onAction?: (value: string) => void | Promise<unknown>;
};

export function Tree(props: TreeProps) {
  const [expanded, setExpanded] = createSignal(props.defaultExpanded ?? []);
  // The SDK retains the full hierarchy for ARIA and navigation. The canvas
  // indents flat sibling rows using each item's --tree-level.
  const rows = createMemo(() => visibleTreeRows(props.items, expanded()));
  return (
    <SdkTree
      aria-label={props.label}
      items={props.items}
      value={props.value}
      defaultValue={props.defaultValue}
      onValueChange={props.onValueChange}
      expanded={expanded()}
      onExpandedChange={(value) => setExpanded(value)}
      onAction={props.onAction}
    >
      <For each={rows()} keyed={(row) => row.item.value}>
        {(row) => (
          <TreeItem value={row().item.value} disabled={row().item.disabled}>
            <Show when={row().item.children} fallback={<span data-slot="tree-indicator" aria-hidden="true" />}>
              {/* ui-sdk's web.css rotates the down chevron when data-expanded is absent. */}
              <TreeItemIndicator><ControlIcon name="down" /></TreeItemIndicator>
            </Show>
            <ControlIcon name={row().item.children ? "folder" : "file"} />
            {/* The flat item handles padding and selection instead of the label. */}
            <TreeItemLabel style={{ all: "unset" }}>{row().item.label}</TreeItemLabel>
          </TreeItem>
        )}
      </For>
    </SdkTree>
  );
}
