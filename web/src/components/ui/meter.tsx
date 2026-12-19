import { Meter as SdkMeter, MeterIndicator, MeterLabel, MeterTrack, MeterValue } from "@ui-sdk/solid/meter";

export function Meter(props: {
  label: string;
  value: number;
  min?: number;
  max?: number;
  tone?: "accent" | "success" | "warning" | "danger" | "info";
  format?: Intl.NumberFormatOptions | ((value: number) => string);
}) {
  return (
    <SdkMeter value={props.value} min={props.min} max={props.max} format={props.format}
      render={(part) => <div {...part} class="b-stack" style={{ gap: "6px" }} />}
    >
      <div class="b-row">
        <MeterLabel>{props.label}</MeterLabel>
        <MeterValue render={(part) => <span {...part} class="b-spacer b-faint b-mono" />} />
      </div>
      <MeterTrack><MeterIndicator style={{ background: props.tone && `var(--b-${props.tone})` }} /></MeterTrack>
    </SdkMeter>
  );
}
