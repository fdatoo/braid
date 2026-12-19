import type { JSX } from "@solidjs/web";
import { Toggle as SdkToggle, ToggleGroup as SdkToggleGroup } from "@ui-sdk/solid/toggle";

type ToggleProps = {
  label?: string;
  children: JSX.Element;
  value?: string;
  pressed?: boolean | "mixed";
  defaultPressed?: boolean | "mixed";
  onPressedChange?: (pressed: boolean) => void;
  disabled?: boolean;
};

export function Toggle(props: ToggleProps) {
  return (
    <SdkToggle
      aria-label={props.label}
      value={props.value}
      pressed={props.pressed}
      defaultPressed={props.defaultPressed}
      onPressedChange={props.onPressedChange}
      disabled={props.disabled}
    >
      {props.children}
    </SdkToggle>
  );
}

type ToggleGroupProps = {
  label: string;
  children: JSX.Element;
  value?: string[];
  defaultValue?: string[];
  onValueChange?: (value: string[]) => void;
  multiple?: boolean;
  disabled?: boolean;
};

export function ToggleGroup(props: ToggleGroupProps) {
  return (
    <SdkToggleGroup
      aria-label={props.label}
      value={props.value}
      defaultValue={props.defaultValue}
      onValueChange={props.onValueChange}
      multiple={props.multiple}
      disabled={props.disabled}
    >
      {props.children}
    </SdkToggleGroup>
  );
}
