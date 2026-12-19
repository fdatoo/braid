import type { ComponentProps } from "solid-js";
import { Tooltip as SdkTooltip, TooltipShortcut as SdkTooltipShortcut } from "@ui-sdk/solid/tooltip";

export { TooltipContent, TooltipTrigger } from "@ui-sdk/solid/tooltip";

export function Tooltip(props: Omit<ComponentProps<typeof SdkTooltip>, "delay">) {
  return <SdkTooltip {...props} delay={500} />;
}

export function TooltipShortcut(props: { shortcut: string }) {
  return <SdkTooltipShortcut shortcut={props.shortcut} render={(part) => <kbd {...part} />} />;
}
