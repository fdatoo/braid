import type { JSX } from "@solidjs/web";
import { Button as SdkButton } from "@ui-sdk/solid/button";
import { Show } from "solid-js";
import { Spinner } from "./spinner";

type ButtonProps = Pick<JSX.HTMLAttributes<HTMLButtonElement>, "aria-haspopup" | "aria-keyshortcuts"> & {
  children: JSX.Element;
  variant?: "default" | "solid" | "ghost" | "destructive" | "outline-destructive";
  size?: "sm" | "md" | "lg";
  type?: "button" | "submit" | "reset";
  disabled?: boolean;
  onClick?: (event: MouseEvent) => void | Promise<unknown>;
} & ({ iconOnly: true; label: string } | { iconOnly?: false; label?: string });

export function Button(props: ButtonProps) {
  return (
    <SdkButton
      type={props.type ?? "button"}
      data-variant={props.variant === "default" ? undefined : props.variant}
      data-size={props.size === "md" ? undefined : props.size}
      data-icon={props.iconOnly ? "" : undefined}
      aria-label={props.label}
      aria-haspopup={props["aria-haspopup"]}
      aria-keyshortcuts={props["aria-keyshortcuts"]}
      disabled={props.disabled}
      onClick={props.onClick}
    >
      {(state) => (
        <>
          <Show when={state.pending || (!props.iconOnly && props.onClick)}>
            <Spinner invisible={!state.pending} />
          </Show>
          <Show when={!props.iconOnly || !state.pending}>{props.children}</Show>
        </>
      )}
    </SdkButton>
  );
}
