import type { JSX } from "@solidjs/web";
import { Collapsible as SdkCollapsible, CollapsiblePanel, CollapsibleTrigger } from "@ui-sdk/solid/collapsible";
import { ControlIcon } from "./control-icon";

type CollapsibleProps = {
  label: JSX.Element;
  children: JSX.Element;
  open?: boolean;
  defaultOpen?: boolean;
  onOpenChange?: (open: boolean) => void;
  disabled?: boolean;
};

export function Collapsible(props: CollapsibleProps) {
  return (
    <SdkCollapsible
      open={props.open}
      defaultOpen={props.defaultOpen}
      onOpenChange={props.onOpenChange}
      disabled={props.disabled}
    >
      <CollapsibleTrigger>
        <ControlIcon name="next" chevron />
        {props.label}
      </CollapsibleTrigger>
      <CollapsiblePanel>{props.children}</CollapsiblePanel>
    </SdkCollapsible>
  );
}
