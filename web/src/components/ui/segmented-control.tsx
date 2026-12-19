import type { JSX } from "@solidjs/web";
import { SegmentedControl as SdkSegmentedControl, SegmentedControlItem } from "@ui-sdk/solid/segmented-control";
import { For } from "solid-js";

type Segment = { value: string; label: JSX.Element; disabled?: boolean };
type SegmentedControlProps = {
  label: string;
  options: readonly Segment[];
  name?: string;
  value?: string | null;
  defaultValue?: string | null;
  onValueChange?: (value: string | null) => void;
  disabled?: boolean;
  readOnly?: boolean;
  required?: boolean;
};

export function SegmentedControl(props: SegmentedControlProps) {
  return (
    <SdkSegmentedControl
      aria-label={props.label}
      name={props.name}
      value={props.value}
      defaultValue={props.defaultValue}
      onValueChange={props.onValueChange}
      disabled={props.disabled}
      readOnly={props.readOnly}
      required={props.required}
    >
      <For each={props.options}>
        {(option) => (
          <SegmentedControlItem value={option.value} disabled={option.disabled}>
            {option.label}
          </SegmentedControlItem>
        )}
      </For>
    </SdkSegmentedControl>
  );
}
