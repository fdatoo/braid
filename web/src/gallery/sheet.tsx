import type { JSX } from "@solidjs/web";
import { For, Show } from "solid-js";

export const galleryRoot = "/_gallery";
const sheets = [
  { id: "foundations", label: "Foundations", title: "Foundations" },
  { id: "controls", label: "Controls", title: "Controls" },
  { id: "overlays", label: "Overlays", title: "Overlays" },
  { id: "data", label: "Data", title: "Data display and feedback" },
  { id: "composites", label: "Composites", title: "Braid composites" },
] as const;

export function Sheet(props: {
  id: typeof sheets[number]["id"];
  eyebrow: string;
  intro: JSX.Element;
  children: JSX.Element;
}) {
  return (
    <main class="b-app ds" style={{ "min-height": "100vh" }}>
      <header class="b-stack" style={{ gap: "8px" }}>
        <span class="b-eyebrow">Design system · {props.eyebrow}</span>
        <h1 class="b-h1" style={{ "font-size": "var(--b-fs-3xl)" }}>
          {sheets.find((sheet) => sheet.id === props.id)?.title}
        </h1>
        <p class="b-muted" style={{ "max-width": "760px" }}>{props.intro}</p>
        <nav class="b-row b-wrap" aria-label="Gallery sheets">
          <For each={sheets}>{(sheet) => (
            <a href={sheet.id === "foundations" ? galleryRoot : `${galleryRoot}/${sheet.id}`}
              aria-current={sheet.id === props.id ? "page" : undefined}
              style={{ "text-decoration": "underline" }}
            >{sheet.label}</a>
          )}</For>
        </nav>
      </header>
      {props.children}
    </main>
  );
}

export function Section(props: { title: string; note?: string; children: JSX.Element }) {
  return (
    <section class="ds-sec">
      <h2 class="b-wrap">
        {props.title}
        <Show when={props.note}><small>{props.note}</small></Show>
      </h2>
      {props.children}
    </section>
  );
}

export function Cell(props: { title?: string; note?: string; children?: JSX.Element }) {
  return (
    <div class="ds-cell">
      <Show when={props.title}><h3 class="b-h3">{props.title}</h3></Show>
      {props.children}
      <Show when={props.note}><span class="ds-tag">{props.note}</span></Show>
    </div>
  );
}

export function Grid(props: { columns: number; children: JSX.Element }) {
  return <div class="ds-grid" style={{
    "grid-template-columns": `repeat(auto-fit, minmax(min(100%, max(200px, calc((100% - ${(props.columns - 1) * 16}px) / ${props.columns}))), 1fr))`,
  }}>{props.children}</div>;
}
