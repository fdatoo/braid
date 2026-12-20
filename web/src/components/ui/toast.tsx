import { Match, Show, Switch } from "solid-js";
import {
  Toast, ToastAction, ToastClose, ToastDescription, ToastProgress,
  ToastRegion as SdkToastRegion, ToastTitle, createToaster,
  toast as sdkToast,
  type ToastRegionProps,
} from "@ui-sdk/solid/toast";
import { Icon } from "../icon";
import { StatusIcon } from "../status-icon";
import { Spinner } from "./spinner";

export { createToaster };

export type ToastKind = "default" | "info" | "success" | "warning" | "error" | "loading";

export type ToastActionOptions = {
  label: string;
  onAction?: () => void | Promise<unknown>;
  href?: string;
  /** Whether pressing the action dismisses the toast. Defaults to true. */
  dismiss?: boolean;
};

export type ToastOptions = {
  kind?: ToastKind;
  title: string;
  body?: string;
  action?: ToastActionOptions;
  /** How long the toast shows, in ms. Defaults to 5000, and to Infinity for errors. */
  duration?: number;
  /** Reuses a toast with this id, updating it instead of adding another. */
  id?: string;
};

function toSdkOptions(options: ToastOptions) {
  const { kind = "default", title, body, action, duration, id } = options;
  return {
    id,
    title,
    description: body,
    type: kind,
    duration: duration ?? (kind === "error" ? Infinity : 5000),
    action: action
      ? {
          label: action.label,
          href: action.href,
          dismiss: action.dismiss,
          onAction: action.onAction ? () => action.onAction!() : undefined,
        }
      : undefined,
  };
}

function showToast(options: ToastOptions): string {
  return sdkToast(toSdkOptions(options));
}

/**
 * Show a toast from anywhere. Mount `<ToastRegion />` once in the app shell;
 * it renders the shared queue this calls into, bottom right, newest first.
 * Errors stay until dismissed, and everything else leaves after 5 seconds,
 * paused on hover or focus. Update a loading toast before then to turn it
 * into a success or error.
 */
export const toast = Object.assign(showToast, {
  /** Close one toast by id, or every toast without one. */
  dismiss(id?: string) {
    sdkToast.dismiss(id);
  },
  /** Update a toast by id, for example turning a loading toast into a success. */
  update(id: string, options: ToastOptions) {
    return sdkToast.update(id, toSdkOptions(options));
  },
});

export function ToastRegion(props: Pick<ToastRegionProps, "toaster" | "shortcut">) {
  return (
    <SdkToastRegion toaster={props.toaster} shortcut={props.shortcut} side="bottom" align="end" expanded maxVisible={5}>
      {(item) => (
        <Toast>
          <div style={{ display: "flex", "flex-direction": "column", gap: "8px", flex: 1, "min-width": 0 }}>
            <div style={{ display: "flex", gap: "10px", "align-items": "flex-start" }}>
              <Switch>
                <Match when={item.type === "success"}><span class="b-toast-icon"><StatusIcon status="passed" /></span></Match>
                <Match when={item.type === "error"}><span class="b-toast-icon"><StatusIcon status="failed" /></span></Match>
                <Match when={item.type === "warning"}><span class="b-toast-icon"><Icon name="warning" /></span></Match>
                <Match when={item.type === "loading"}>
                  <span class="b-toast-icon" style={{ display: "flex" }}><Spinner /></span>
                </Match>
                <Match when={item.type === "default" || item.type === "info"}>
                  <span class="b-toast-icon b-faint"><Icon name="inbox" size="sm" /></span>
                </Match>
              </Switch>
              <div class="b-toast-text">
                <Show when={item.title != null}><ToastTitle /></Show>
                <Show when={item.description != null}><ToastDescription /></Show>
              </div>
              <Show when={item.action}><ToastAction /></Show>
              <Show when={item.cancel}>{(cancel) => (
                <ToastClose action={cancel().onCancel}>{cancel().label}</ToastClose>
              )}</Show>
            </div>
            <ToastProgress />
          </div>
        </Toast>
      )}
    </SdkToastRegion>
  );
}
