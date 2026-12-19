// The host control supplies the accessible busy state and announcement.
export function Spinner(props: { invisible?: boolean }) {
  return (
    <span
      data-slot="spinner"
      aria-hidden="true"
      style={props.invisible ? { visibility: "hidden", animation: "none" } : undefined}
    />
  );
}
