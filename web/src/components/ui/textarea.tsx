import { Textarea as SdkTextarea } from "@ui-sdk/solid/textarea";

type TextareaProps = {
  label?: string;
  name?: string;
  value?: string;
  defaultValue?: string;
  onValueChange?: (value: string) => void;
  placeholder?: string;
  rows?: number;
  disabled?: boolean;
  readOnly?: boolean;
  required?: boolean;
};

export function Textarea(props: TextareaProps) {
  return <SdkTextarea
    aria-label={props.label}
    name={props.name}
    value={props.value}
    defaultValue={props.defaultValue}
    onValueChange={props.onValueChange}
    placeholder={props.placeholder}
    rows={props.rows}
    disabled={props.disabled}
    readonly={props.readOnly}
    required={props.required}
    autoResize
  />;
}
