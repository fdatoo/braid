import { Show, type Accessor } from "solid-js";
import { Banner } from "../../components/banner";
import type { ConnectionState } from "../../data/events";

export function ConnectionBanner(props: { connectionState: Accessor<ConnectionState> }) {
  return (
    <Show when={props.connectionState() !== "connected"}>
      <Banner
        tone="warning"
        layout="flat"
        title={props.connectionState() === "reconnecting" ? "Reconnecting…" : "Offline"}
        icon={<svg class="b-i" viewBox="0 0 16 16" aria-hidden="true"><path d="M2 2l12 12M5 5.5A3.5 3.5 0 0 0 4.5 12.5H11M12.7 11.6A2.8 2.8 0 0 0 11.5 6.5 4 4 0 0 0 7 3.6" /></svg>}
      >
        The live connection is not available. What you see may be out of date. Saved drafts are kept on this device.
      </Banner>
    </Show>
  );
}
