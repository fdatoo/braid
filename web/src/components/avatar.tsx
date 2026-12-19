import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";
import { Avatar as SdkAvatar, AvatarFallback, AvatarImage } from "@ui-sdk/solid/avatar";

type AvatarProps = {
  name: string;
  initials: string;
  src?: string;
  size?: "sm" | "lg" | "xl";
  decorative?: boolean;
} & ({ agent: true; color?: never } | { agent?: false; color?: 1 | 2 | 3 | 4 | 5 });

export function Avatar(props: AvatarProps) {
  return (
    <SdkAvatar
      data-size={props.size ?? "sm"}
      data-agent={props.agent ? "" : undefined}
      title={props.name}
      role={props.decorative ? undefined : "img"}
      aria-label={props.decorative ? undefined : props.name}
      aria-hidden={props.decorative ? "true" : undefined}
      style={{ background: props.color ? `var(--b-p${props.color})` : undefined }}
    >
      <Show when={props.src}>{(src) => (
        <AvatarImage src={src()} alt="" style={{ width: "100%", height: "100%", "object-fit": "cover" }} />
      )}</Show>
      <AvatarFallback aria-hidden="true">{props.initials}</AvatarFallback>
    </SdkAvatar>
  );
}

export function AvatarStack(props: { children: JSX.Element }) {
  return <span class="b-avstack">{props.children}</span>;
}
