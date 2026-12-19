import type { ComponentProps } from "solid-js";
import { Drawer as SdkDrawer, DrawerBackdrop, DrawerContent as SdkDrawerContent } from "@ui-sdk/solid/drawer";

export {
  DrawerClose, DrawerDescription, DrawerTitle, DrawerTrigger, createDrawerController,
} from "@ui-sdk/solid/drawer";

export function Drawer(props: Omit<ComponentProps<typeof SdkDrawer>, "side">) {
  return <SdkDrawer {...props} side="right" />;
}

export function DrawerContent(props: ComponentProps<typeof SdkDrawerContent>) {
  return (
    <>
      <DrawerBackdrop />
      <SdkDrawerContent style={{ padding: 0, gap: 0, "max-width": "100%" }} {...props} />
    </>
  );
}
