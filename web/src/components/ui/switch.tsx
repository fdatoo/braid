import { Switch as SdkSwitch, SwitchThumb } from "@ui-sdk/solid/switch";

type SwitchProps = {
  label: string;
  name?: string;
  checked?: boolean;
  defaultChecked?: boolean;
  onCheckedChange?: (checked: boolean) => void;
  disabled?: boolean;
  readOnly?: boolean;
  required?: boolean;
};

export function Switch(props: SwitchProps) {
  return (
    <SdkSwitch
      aria-label={props.label}
      name={props.name}
      checked={props.checked}
      defaultChecked={props.defaultChecked}
      onCheckedChange={props.onCheckedChange}
      disabled={props.disabled}
      readOnly={props.readOnly}
      required={props.required}
    >
      <SwitchThumb />
    </SdkSwitch>
  );
}
