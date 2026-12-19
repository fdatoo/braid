import type { JSX } from "@solidjs/web";
import { Field as SdkField, FieldDescription, FieldError, FieldLabel } from "@ui-sdk/solid/field";
import { Show } from "solid-js";
import { ControlIcon } from "./control-icon";

type FieldProps = {
  label: JSX.Element;
  description?: JSX.Element;
  error?: string;
  name?: string;
  disabled?: boolean;
  children: JSX.Element;
};

export function Field(props: FieldProps) {
  return (
    <SdkField name={props.name} disabled={props.disabled} invalid={props.error ? true : undefined}>
      <FieldLabel>{props.label}</FieldLabel>
      {props.children}
      <Show when={props.description != null}>
        <FieldDescription>{props.description}</FieldDescription>
      </Show>
      <FieldError>
        {(state) => <><ControlIcon name="warning" />{props.error ?? state.message}</>}
      </FieldError>
    </SdkField>
  );
}
