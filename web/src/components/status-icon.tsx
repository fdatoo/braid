import { Match, Switch } from "solid-js";

type Status = "passed" | "failed" | "running" | "pending" | "skipped" | "in-review" |
  "in-progress" | "open" | "draft" | "merged" | "closed" | "queued";

export function StatusIcon(props: { status: Status; label?: string }) {
  return (
    <svg class="b-st" viewBox="0 0 14 14"
      role={props.label ? "img" : undefined} aria-label={props.label}
      aria-hidden={props.label ? undefined : "true"}
      fill="none" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"
    >
      <Switch>
        <Match when={props.status === "passed" || props.status === "failed"}>
          <circle cx="7" cy="7" r="6.25" fill={props.status === "passed" ? "var(--b-success)" : "var(--b-danger)"} />
          <path stroke="var(--b-bg)" d={props.status === "passed" ? "M4.3 7.2l1.8 1.8 3.6-3.6" : "M5 5l4 4M9 5l-4 4"} />
        </Match>
        <Match when={props.status === "running"}>
          <circle cx="7" cy="7" r="5.5" stroke="var(--b-line-2)" />
          <path d="M7 1.5a5.5 5.5 0 0 1 5.5 5.5" stroke="var(--b-warning)" />
        </Match>
        <Match when={props.status === "pending" || props.status === "skipped"}>
          <circle cx="7" cy="7" r="5.5" stroke="var(--b-text-3)" />
          <Switch>
            <Match when={props.status === "pending"}><circle cx="7" cy="7" r="1.6" fill="var(--b-text-3)" /></Match>
            <Match when={props.status === "skipped"}><path d="M4.5 7h5" stroke="var(--b-text-3)" /></Match>
          </Switch>
        </Match>
        <Match when={props.status === "in-review" || props.status === "in-progress"}>
          <circle cx="7" cy="7" r="5.5" stroke={props.status === "in-review" ? "var(--b-info)" : "var(--b-warning)"} />
          <path d={props.status === "in-review" ? "M7 3.5a3.5 3.5 0 1 1-3.5 3.5H7z" : "M7 3.5a3.5 3.5 0 0 1 0 7z"}
            fill={props.status === "in-review" ? "var(--b-info)" : "var(--b-warning)"} />
        </Match>
        <Match when={props.status === "open"}>
          <g stroke="var(--b-success)">
            <circle cx="3.5" cy="3.5" r="1.4" /><circle cx="3.5" cy="10.5" r="1.4" /><circle cx="10.5" cy="10.5" r="1.4" />
            <path d="M3.5 5v4M10.5 9V6a1.8 1.8 0 0 0-1.8-1.8H7" />
          </g>
        </Match>
        <Match when={props.status === "draft" || props.status === "closed"}>
          <g stroke={props.status === "draft" ? "var(--b-text-3)" : "var(--b-danger)"}>
            <circle cx="3.5" cy="3.5" r="1.4" /><circle cx="3.5" cy="10.5" r="1.4" /><circle cx="10.5" cy="10.5" r="1.4" />
            <path d={props.status === "draft" ? "M3.5 5v4M10.5 7.5v1M10.5 4v1" : "M3.5 5v4M9 3l3 3M12 3L9 6"} />
          </g>
        </Match>
        <Match when={props.status === "merged"}>
          <g stroke="var(--b-merged)">
            <circle cx="3.5" cy="3" r="1.4" /><circle cx="3.5" cy="11" r="1.4" /><circle cx="10.5" cy="7" r="1.4" />
            <path d="M3.5 4.4v5.2M3.5 4.5c0 2.5 2.5 2.5 5.6 2.5" />
          </g>
        </Match>
        <Match when={props.status === "queued"}>
          <g stroke="var(--b-accent)">
            <path d="M2 3.5h7M2 7h7M2 10.5h4.5M10.5 8.8V10l.8.6" /><circle cx="10.5" cy="10" r="2.5" />
          </g>
        </Match>
      </Switch>
    </svg>
  );
}
