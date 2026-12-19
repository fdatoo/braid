import type { ComponentProps } from "solid-js";
import { omit } from "solid-js";
import { MenuItem as SdkMenuItem } from "@ui-sdk/solid/menu";

export {
  Menu, MenuCheckboxItem, MenuContent, MenuGroup, MenuGroupLabel, MenuItemIcon, MenuItemIndicator,
  MenuRadioGroup, MenuRadioItem, MenuSeparator, MenuShortcut, MenuSub, MenuSubContent, MenuSubTrigger,
  MenuTrigger, createMenuController,
} from "@ui-sdk/solid/menu";

export function MenuItem(props: ComponentProps<typeof SdkMenuItem> & { destructive?: boolean }) {
  return (
    <SdkMenuItem
      {...omit(props, "destructive")}
      data-destructive={props.destructive ? "" : undefined}
    />
  );
}
