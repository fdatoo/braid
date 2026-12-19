import type { JSX } from "@solidjs/web";
import { Show, type ComponentProps } from "solid-js";
import {
  AlertDialog as SdkAlertDialog, AlertDialogBackdrop, AlertDialogClose, AlertDialogContent,
  AlertDialogDescription, AlertDialogTitle, AlertDialogTrigger, createConfirm,
} from "@ui-sdk/solid/alert-dialog";

export type ConfirmOptions = {
  title: string;
  description?: string;
  confirmLabel: string;
  cancelLabel?: string;
  tone?: "danger" | "neutral";
};

const requestConfirmation = createConfirm<ConfirmOptions>();

/** Ask through the app's ConfirmHost. Escape, Cancel and abort all resolve false. */
export function confirm(options: ConfirmOptions, lifecycle?: { signal?: AbortSignal }) {
  return requestConfirmation(options, lifecycle);
}

/** Mount once in the app shell before calling confirm(). */
export function ConfirmHost() {
  return (
    <SdkAlertDialog controller={requestConfirmation.controller}>
      <ConfirmationSurface>
        {(state) => <Show when={state.payload}>{(options) => <Confirmation {...options()} />}</Show>}
      </ConfirmationSurface>
    </SdkAlertDialog>
  );
}

export function AlertDialog(props: ConfirmOptions & { trigger: JSX.Element; onConfirm: () => void | Promise<unknown> }) {
  return (
    <SdkAlertDialog>
      <AlertDialogTrigger data-variant="">{props.trigger}</AlertDialogTrigger>
      <ConfirmationSurface><Confirmation {...props} /></ConfirmationSurface>
    </SdkAlertDialog>
  );
}

function ConfirmationSurface(props: Pick<ComponentProps<typeof AlertDialogContent<ConfirmOptions>>, "children">) {
  return (
    <>
      <AlertDialogBackdrop />
      <AlertDialogContent<ConfirmOptions>
        initialFocus='[data-slot="alert-dialog-close"]'
        style={{ padding: 0, gap: 0, "max-width": "calc(100% - 2rem)" }}
        children={props.children}
      />
    </>
  );
}

function Confirmation(props: ConfirmOptions & { onConfirm?: () => void | Promise<unknown> }) {
  return (
    <>
      <div class="b-dialog-body">
        <AlertDialogTitle>{props.title}</AlertDialogTitle>
        <Show when={props.description}>
          <AlertDialogDescription>{props.description}</AlertDialogDescription>
        </Show>
      </div>
      <div class="b-dialog-foot">
        <AlertDialogClose data-variant="ghost">{props.cancelLabel ?? "Cancel"}</AlertDialogClose>
        <AlertDialogClose
          data-variant={props.tone === "neutral" ? "solid" : "destructive"}
          value="confirm"
          action={props.onConfirm}
        >
          {props.confirmLabel}
        </AlertDialogClose>
      </div>
    </>
  );
}
