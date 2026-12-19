const paths = {
  check: "M3 8.5l3 3 7-7",
  mixed: "M3 8h10M9 4l4 4-4 4",
  remove: "M4 4l8 8M12 4l-8 8",
  warning: "M8 2l6.5 11.5h-13zM8 6.5v3M8 11.5v.1",
  previous: "M10 3.5L5.5 8l4.5 4.5",
  next: "M6 3.5L10.5 8 6 12.5",
  down: "M3.5 6L8 10.5 12.5 6",
  folder: "M1.5 4a1 1 0 0 1 1-1h3.5l1.5 1.5h6a1 1 0 0 1 1 1V12a1 1 0 0 1-1 1h-11a1 1 0 0 1-1-1z",
  file: "M4 1.5h5l3 3v10H4zM9 1.5v3h3",
};

export function ControlIcon(props: { name: keyof typeof paths; chevron?: boolean }) {
  return (
    <svg class={props.chevron ? "b-i sm b-chev" : "b-i sm"} viewBox="0 0 16 16" aria-hidden="true">
      <path d={paths[props.name]} />
    </svg>
  );
}
