import {
  Progress as SdkProgress, ProgressIndicator, ProgressLabel, ProgressTrack, ProgressValue,
} from "@ui-sdk/solid/progress";
import { Show } from "solid-js";

export function Progress(props: {
  label: string;
  value?: number | null;
  min?: number;
  max?: number;
  format?: Intl.NumberFormatOptions | ((value: number) => string);
}) {
  return (
    <SdkProgress value={props.value} min={props.min} max={props.max} format={props.format}
      render={(part) => <div {...part} class="b-stack" style={{ gap: "6px" }} />}
    >
      <div class="b-row">
        <ProgressLabel>{props.label}</ProgressLabel>
        <Show when={props.value != null}>
          <ProgressValue render={(part) => <span {...part} class="b-spacer b-faint b-mono" />} />
        </Show>
      </div>
      <ProgressTrack><ProgressIndicator /></ProgressTrack>
    </SdkProgress>
  );
}
