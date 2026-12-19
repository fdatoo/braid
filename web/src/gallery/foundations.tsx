import { For } from "solid-js";
import { Avatar, AvatarStack } from "../components/avatar";
import { Badge } from "../components/badge";
import { Icon } from "../components/icon";
import { StatusIcon } from "../components/status-icon";
import { Cell, Grid, Section, Sheet } from "./sheet";

const surfaces = ["bg", "panel", "raised", "float", "line", "line-2"];
const tones = [
  ["accent", "Accent · merged", "Primary actions, focus, selection, merged and queued work."],
  ["success", "Success", "Passing checks, open pull requests, additions."],
  ["warning", "Warning", "Running, in progress, dry run, paused."],
  ["danger", "Danger", "Failures, ejections, deletions, conflicts."],
  ["info", "Info", "In review, hunks, neutral notices."],
] as const;
const type = [
  ["3xl", 600, "Display 28 / 600", "empty states, error codes"],
  ["2xl", 600, "Page title 20 / 600", "issue and PR titles"],
  ["xl", 600, "Section 16 / 600", "dialog and settings sections"],
  ["lg", 500, "Heading 14 / 500", "headers, dialog titles, command input"],
  ["md", 400, "Body 13 / 400", "default UI text"],
  ["sm", 400, "Meta 12 / 400", "timestamps, labels and descriptions"],
  ["xs", 400, "Micro 11 / 400", "group labels and counts"],
] as const;
const statuses = [
  ["in-progress", "In progress"], ["in-review", "In review"], ["open", "Open"],
  ["draft", "Draft"], ["queued", "In queue"], ["merged", "Merged"], ["closed", "Closed"],
  ["passed", "Passed"], ["running", "Running"], ["pending", "Waiting"], ["failed", "Failed"],
  ["skipped", "Skipped"],
] as const;
const themeContract = [
  ["background", "var(--b-bg)"], ["foreground", "var(--b-text)"],
  ["muted", "var(--b-raised)"], ["muted-foreground", "var(--b-text-2)"],
  ["border", "var(--b-line)"], ["input", "var(--b-line-2)"], ["primary", "var(--b-accent)"],
  ["destructive", "var(--b-danger)"], ["ring", "var(--b-accent)"], ["radius", "6px"],
  ["spacing", "4px"], ["font-size", "13px"],
];

export function Foundations() {
  return (
    <Sheet id="foundations" eyebrow="src/styles/braid.css" intro={
      <>Braid tokens (<code>--b-*</code>) feed the ui-sdk theme contract (<code>--ui-*</code>).
        Each color token in the surfaces below uses <code>light-dark()</code> and follows <code>data-theme</code>.</>
    }>
      <Section title="Surfaces and text" note="dark · light">
        <Grid columns={2}>
          <For each={["dark", "light"]}>{(theme) => (
            <div class="b-app ds-cell" data-theme={theme} style={{ padding: "20px", background: "var(--b-bg)" }}>
              <h3 class="b-h3">{theme === "dark" ? "Dark" : "Light"}</h3>
              <div class="ds-grid" style={{ "grid-template-columns": "repeat(3, minmax(0, 1fr))" }}>
                <For each={surfaces}>{(surface) => (
                  <div class="b-stack" style={{ gap: "6px" }}>
                    <div class="ds-sw" style={{ background: `var(--b-${surface})` }} />
                    <span>{surface}</span>
                    <span class="ds-tag">--b-{surface}</span>
                  </div>
                )}</For>
              </div>
              <div class="b-row b-wrap">
                <span>Text <span class="ds-tag">--b-text</span></span>
                <span class="b-muted">Muted <span class="ds-tag">--b-text-2</span></span>
                <span class="b-faint">Faint <span class="ds-tag">--b-text-3</span></span>
              </div>
            </div>
          )}</For>
        </Grid>
      </Section>

      <Section title="Accent and status" note="meaning is fixed: never reuse a status colour for decoration">
        <Grid columns={6}>
          <For each={tones}>{([tone, label, description]) => (
            <Cell note={`--b-${tone}`}>
              <div class="ds-sw" style={{ background: `var(--b-${tone})` }} />
              <h3 class="b-h3">{label}</h3>
              <span class="b-muted">{description}</span>
            </Cell>
          )}</For>
          <Cell note="--b-diff-add · --b-diff-del">
            <div class="ds-sw" style={{ background: "linear-gradient(90deg, var(--b-diff-add) 50%, var(--b-diff-del) 50%)" }} />
            <h3 class="b-h3">Diff</h3>
            <span class="b-muted">Line and word backgrounds for added and removed code.</span>
          </Cell>
        </Grid>
        <div class="b-row b-wrap">
          <For each={tones}>{([tone]) => <Badge tone={tone}>{tone}-soft</Badge>}</For>
          <span class="b-faint">People get fixed avatar fills, never status colours:</span>
          <AvatarStack>
            <Avatar name="mira" initials="M" color={1} />
            <Avatar name="jonas" initials="J" color={2} />
            <Avatar name="aiko" initials="A" color={3} />
            <Avatar name="sam" initials="S" color={4} />
            <Avatar name="lea" initials="L" color={5} />
          </AvatarStack>
          <span class="b-faint">Agents get a square, accent-tinted avatar:</span>
          <Avatar name="Claude Code" initials="CC" agent />
          <Avatar name="Codex" initials="CX" agent />
          <Avatar name="Tandem" initials="T" agent />
        </div>
      </Section>

      <Section title="Type" note="Atkinson Hyperlegible Next for UI · Atkinson Hyperlegible Mono for code, IDs, shortcuts and numbers">
        <div class="b-card">
          <For each={type}>{([size, weight, label, use]) => (
            <div class="b-set-row">
              <span style={{ "font-size": `var(--b-fs-${size})`, "font-weight": weight }}>{label}</span>
              <span class="ds-tag">--b-fs-{size} · {use}</span>
            </div>
          )}</For>
          <div class="b-set-row">
            <span class="b-mono">BRD-412 · a1f9c3e · braid merge 1284 --when-ready</span>
            <span class="ds-tag">--b-mono · code, IDs, CLI</span>
          </div>
        </div>
      </Section>

      <Section title="Space, radius, elevation" note="4px base, matching --ui-spacing">
        <Grid columns={3}>
          <Cell title="Spacing">
            <div class="b-row b-wrap" style={{ "align-items": "end" }}>
              <For each={[1, 2, 3, 4, 5, 6, 8, 12]}>{(units) => (
                <div class="b-stack" style={{ "align-items": "center", gap: "4px" }}>
                  <div style={{
                    width: `calc(var(--b-sp) * ${units})`, height: `calc(var(--b-sp) * ${units})`,
                    background: "var(--b-accent)",
                  }} />
                  <span class="ds-tag">{units}</span>
                </div>
              )}</For>
            </div>
            <span class="b-muted">Rows are 30 (nav), 36 (menu, command), 40 (list) and 48 (page header) high.</span>
          </Cell>
          <Cell title="Radius">
            <div class="b-row b-wrap">
              <For each={[["sm", 4], ["md", 6], ["lg", 8], ["xl", 12]]}>{([radius, size]) => (
                <div class="b-stack" style={{ "align-items": "center", gap: "4px" }}>
                  <div style={{
                    width: "44px", height: "44px", border: "1px solid var(--b-line-2)",
                    background: "var(--b-raised)", "border-radius": `var(--b-r-${radius})`,
                  }} />
                  <span class="ds-tag">{radius} {size}</span>
                </div>
              )}</For>
            </div>
            <span class="b-muted">Kbd and chips 4, controls 6, cards and popovers 8, dialogs 12.</span>
          </Cell>
          <Cell title="Elevation">
            <div class="b-row b-wrap">
              <For each={[["Panel", undefined], ["Popup", "pop"], ["Dialog", "dialog"]]}>{([label, shadow]) => (
                <div class="b-stack" style={{ "align-items": "center", gap: "4px" }}>
                  <div style={{
                    width: "80px", height: "48px", border: "1px solid var(--b-line)",
                    background: shadow ? "var(--b-float)" : "var(--b-panel)",
                    "border-radius": shadow === "dialog" ? "var(--b-r-xl)" : "var(--b-r-lg)",
                    "box-shadow": shadow && `var(--b-shadow-${shadow})`,
                  }} />
                  <span class="ds-tag">{label}</span>
                </div>
              )}</For>
            </div>
            <span class="b-muted">Flat panels use lines. Only popups and dialogs cast shadows.</span>
          </Cell>
        </Grid>
      </Section>

      <Section title="Motion" note="driven by ui-sdk’s data-starting-style and data-ending-style">
        <div class="b-card">
          <div class="b-set-row">
            <span>Popups <span class="b-muted">Fade and scale from .97 at the anchor.</span></span>
            <span class="ds-tag">--b-dur-fast 120ms · --b-ease</span>
          </div>
          <div class="b-set-row">
            <span>Dialogs and drawers <span class="b-muted">Backdrop fades, dialogs scale from .97, drawers slide 16px.</span></span>
            <span class="ds-tag">--b-dur 180ms</span>
          </div>
          <div class="b-set-row">
            <span>Live state <span class="b-muted">Spinners, indeterminate progress and skeleton shimmer only.</span></span>
            <span class="ds-tag">Disabled by prefers-reduced-motion</span>
          </div>
        </div>
      </Section>

      <Section title="Icons" note="16px, 1.5 stroke, currentColor · src/components/icon.tsx">
        <div class="b-row b-wrap b-muted">
          <For each={["check", "close", "inbox", "next", "pause", "plus", "warning"] as const}>
            {(name) => <Icon name={name} label={name} />}
          </For>
        </div>
        <div class="b-row b-wrap b-muted">
          <For each={statuses}>{([status, label]) => <span class="b-row"><StatusIcon status={status} />{label}</span>}</For>
        </div>
      </Section>

      <Section title="ui-sdk theme contract" note="braid.css § 1 · read by @ui-sdk/core/web.css">
        <dl class="ds-grid" style={{ margin: 0 }}>
          <For each={themeContract}>{([property, value]) => (
            <div class="ds-cell b-mono"><dt>--ui-{property}</dt><dd class="b-muted" style={{ margin: 0 }}>{value}</dd></div>
          )}</For>
        </dl>
      </Section>
    </Sheet>
  );
}
