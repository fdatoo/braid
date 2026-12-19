import type { JSX } from "@solidjs/web";
import { Input as SdkInput, InputGroup as SdkInputGroup } from "@ui-sdk/solid/input";
import type { ComponentProps } from "solid-js";

type InputProps = Pick<ComponentProps<typeof SdkInput>,
  "name" | "value" | "defaultValue" | "placeholder" | "autocomplete" | "inputmode" |
  "disabled" | "required" | "pattern"
> & {
  type?: "text" | "search" | "email" | "password" | "url" | "tel";
  label?: string;
  readOnly?: boolean;
  minLength?: number;
  maxLength?: number;
  onValueChange?: (value: string) => void;
};

export function Input(props: InputProps) {
  return (
    <SdkInput
      type={props.type ?? "text"}
      name={props.name}
      aria-label={props.label}
      value={props.value}
      defaultValue={props.defaultValue}
      onValueChange={props.onValueChange}
      placeholder={props.placeholder}
      autocomplete={props.autocomplete}
      inputmode={props.inputmode}
      disabled={props.disabled}
      readonly={props.readOnly}
      required={props.required}
      minlength={props.minLength}
      maxlength={props.maxLength}
      pattern={props.pattern}
    />
  );
}

export function InputGroup(props: { start?: JSX.Element; end?: JSX.Element; children: JSX.Element }) {
  return (
    <SdkInputGroup>
      {props.start}
      {props.children}
      {props.end}
    </SdkInputGroup>
  );
}
