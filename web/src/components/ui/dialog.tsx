import type { ComponentProps } from "solid-js";
import { DialogBackdrop, DialogContent as SdkDialogContent } from "@ui-sdk/solid/dialog";

export {
  Dialog, DialogClose, DialogDescription, DialogTitle, DialogTrigger, createDialogController,
} from "@ui-sdk/solid/dialog";

export function DialogContent(props: ComponentProps<typeof SdkDialogContent>) {
  return (
    <>
      <DialogBackdrop />
      <SdkDialogContent style={{ padding: 0, gap: 0, "max-width": "calc(100% - 2rem)" }} {...props} />
    </>
  );
}
