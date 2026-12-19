import { Match, Show, Switch } from "solid-js";
import {
  Toast, ToastAction, ToastClose, ToastDescription, ToastRegion as SdkToastRegion, ToastTitle,
  type ToastRegionProps,
} from "@ui-sdk/solid/toast";
import { Icon } from "../icon";
import { StatusIcon } from "../status-icon";
import { Spinner } from "./spinner";

export { createToaster, toast } from "@ui-sdk/solid/toast";

export function ToastRegion(props: Pick<ToastRegionProps, "toaster" | "shortcut">) {
  return (
    <SdkToastRegion toaster={props.toaster} shortcut={props.shortcut} side="bottom" align="end" expanded>
      {(item) => (
        <Toast>
          <Switch>
            <Match when={item.type === "success"}><span class="b-toast-icon"><StatusIcon status="passed" /></span></Match>
            <Match when={item.type === "error"}><span class="b-toast-icon"><StatusIcon status="failed" /></span></Match>
            <Match when={item.type === "warning"}><span class="b-toast-icon"><Icon name="warning" /></span></Match>
            <Match when={item.type === "loading"}>
              <span class="b-toast-icon" style={{ display: "flex" }}><Spinner /></span>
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
        </Toast>
      )}
    </SdkToastRegion>
  );
}
