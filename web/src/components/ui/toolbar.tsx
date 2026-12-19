import type { JSX } from "@solidjs/web";
import {
  Toolbar as SdkToolbar,
  ToolbarButton as SdkToolbarButton,
  ToolbarLink as SdkToolbarLink,
  ToolbarSeparator as SdkToolbarSeparator,
} from "@ui-sdk/solid/toolbar";

export function Toolbar(props: { label: string; disabled?: boolean; children: JSX.Element }) {
  return <SdkToolbar aria-label={props.label} disabled={props.disabled}>{props.children}</SdkToolbar>;
}

type ToolbarButtonProps = {
  label?: string;
  children: JSX.Element;
  pressed?: boolean;
  disabled?: boolean;
  onClick?: (event: MouseEvent) => void;
};

export function ToolbarButton(props: ToolbarButtonProps) {
  return (
    <SdkToolbarButton
      aria-label={props.label}
      aria-pressed={props.pressed === undefined ? undefined : props.pressed ? "true" : "false"}
      data-pressed={props.pressed ? "" : undefined}
      disabled={props.disabled}
      onClick={props.onClick}
    >
      {props.children}
    </SdkToolbarButton>
  );
}

export function ToolbarLink(props: { href: string; label?: string; children: JSX.Element }) {
  return <SdkToolbarLink href={props.href} aria-label={props.label}>{props.children}</SdkToolbarLink>;
}

export function ToolbarSeparator() {
  return <SdkToolbarSeparator />;
}
