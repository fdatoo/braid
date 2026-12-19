import { Checkbox as SdkCheckbox, CheckboxIndicator } from "@ui-sdk/solid/checkbox";
import { ControlIcon } from "./control-icon";

type Checked = boolean | "indeterminate";
type CheckboxProps = {
  label: string;
  name?: string;
  checked?: Checked;
  defaultChecked?: Checked;
  onCheckedChange?: (checked: Checked) => void;
  disabled?: boolean;
  readOnly?: boolean;
  required?: boolean;
};

export function Checkbox(props: CheckboxProps) {
  return (
    <label class="b-choice">
      <SdkCheckbox
        aria-label={props.label}
        name={props.name}
        checked={props.checked}
        defaultChecked={props.defaultChecked}
        onCheckedChange={props.onCheckedChange}
        disabled={props.disabled}
        readOnly={props.readOnly}
        required={props.required}
      >
        <CheckboxIndicator>
          {(state) => <ControlIcon name={state.indeterminate ? "mixed" : "check"} />}
        </CheckboxIndicator>
      </SdkCheckbox>
      <span>{props.label}</span>
    </label>
  );
}
