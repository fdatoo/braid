import { Radio as SdkRadio, RadioGroup as SdkRadioGroup } from "@ui-sdk/solid/radio";
import { For, Show, createUniqueId } from "solid-js";

type RadioOption = { value: string; label: string; description?: string; disabled?: boolean };
type RadioGroupProps = {
  label: string;
  options: readonly RadioOption[];
  name?: string;
  value?: string | null;
  defaultValue?: string | null;
  onValueChange?: (value: string | null) => void;
  disabled?: boolean;
  readOnly?: boolean;
  required?: boolean;
};

export function RadioGroup(props: RadioGroupProps) {
  return (
    <SdkRadioGroup
      aria-label={props.label}
      name={props.name}
      value={props.value}
      defaultValue={props.defaultValue}
      onValueChange={props.onValueChange}
      disabled={props.disabled}
      readOnly={props.readOnly}
      required={props.required}
    >
      <For each={props.options}>{(option) => <Radio option={option} />}</For>
    </SdkRadioGroup>
  );
}

function Radio(props: { option: RadioOption }) {
  const descriptionId = createUniqueId();
  return (
    <label class="b-choice">
      <SdkRadio
        value={props.option.value}
        disabled={props.option.disabled}
        aria-label={props.option.label}
        aria-describedby={props.option.description ? descriptionId : undefined}
      />
      <span>
        {props.option.label}
        <Show when={props.option.description}>
          <span id={descriptionId} class="b-faint">{props.option.description}</span>
        </Show>
      </span>
    </label>
  );
}
