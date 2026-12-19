const paths = {
  check: "M3 8.5l3 3 7-7",
  close: "M4 4l8 8M12 4l-8 8",
  inbox: "M2 9l2-6h8l2 6v4H2zM2 9h3.5l1 2h3l1-2H14",
  next: "M6 3.5L10.5 8 6 12.5",
  pause: "M5.5 3.5v9M10.5 3.5v9",
  plus: "M8 3v10M3 8h10",
  warning: "M8 2l6.5 11.5h-13zM8 6.5v3M8 11.5v.1",
};

export function Icon(props: { name: keyof typeof paths; size?: "sm" | "md"; label?: string }) {
  return (
    <svg
      class={props.size === "sm" ? "b-i sm" : "b-i"}
      viewBox="0 0 16 16"
      role={props.label ? "img" : undefined}
      aria-label={props.label}
      aria-hidden={props.label ? undefined : "true"}
    >
      <path d={paths[props.name]} />
    </svg>
  );
}
