import type { JSX } from "@solidjs/web";

type SkeletonProps = Pick<JSX.CSSProperties, "width" | "height" | "flex"> & { shape?: "block" | "circle" };

// Mark the loading region aria-busy; individual placeholders carry no content.
export function Skeleton(props: SkeletonProps) {
  return (
    <div class="b-skel" aria-hidden="true"
      style={{
        width: props.width, height: props.height, flex: props.flex,
        "border-radius": props.shape === "circle" ? "50%" : undefined,
      }}
    />
  );
}
