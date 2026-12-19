import type { JSX } from "@solidjs/web";
import { For } from "solid-js";
import { Avatar, AvatarStack } from "../components/avatar";
import { Badge, Pill } from "../components/badge";
import { Banner } from "../components/banner";
import { EmptyState } from "../components/empty-state";
import { Icon } from "../components/icon";
import { Kbd } from "../components/kbd";
import { ListGroup } from "../components/list-group";
import { ListRow } from "../components/list-row";
import { Skeleton } from "../components/skeleton";
import { StatusIcon } from "../components/status-icon";
import { Button } from "../components/ui/button";
import { Checkbox } from "../components/ui/checkbox";
import { Link } from "../components/ui/link";
import { Listbox } from "../components/ui/listbox";
import { Meter } from "../components/ui/meter";
import { Progress } from "../components/ui/progress";
import { Cell, Grid, Section, Sheet } from "./sheet";

function Rows() {
  return (
    <Section title="List rows" note="components/list-row.tsx · keyboard via @ui-sdk/solid/listbox">
      <div class="b-card" id="list-rows">
        <Listbox label="Recent work" multiple defaultValue={["BRD-421"]}>
          <ListGroup title="In review" count={2} icon={<StatusIcon status="in-review" />}>
            <ListRow value="BRD-412" idText="BRD-412" title="Batch compatible changes in the merge queue"
              status={<StatusIcon status="in-review" />} meta={
                <><Pill>merge-queue</Pill><span class="b-mono">#1284</span><Avatar name="mira" initials="M" color={1} /><span>38m</span></>
              }
            />
            <ListRow value="BRD-421" idText="BRD-421" title="Restack stacked pull requests when the parent merges"
              status={<StatusIcon status="in-progress" />} meta={
                <><Badge tone="accent">live</Badge><Avatar name="Claude Code" initials="CC" agent /><span>12m</span></>
              }
            />
          </ListGroup>
          <ListRow value="1279" idText="#1279" title="Stream pipeline logs instead of polling"
            status={<StatusIcon status="open" />} meta={
              <>
                <span class="b-mono">aiko/log-stream</span><StatusIcon status="passed" />
                <span class="b-mono"><span class="ok">+212</span> <span class="bad">−140</span></span>
                <Avatar name="aiko" initials="A" color={3} /><span>5h</span>
              </>
            }
          />
          <ListRow value="s-2304" idText="s-2304" title="Restack stacked pull requests · BRD-421"
            status={<Avatar name="Claude Code" initials="CC" agent />}
            meta={<><Badge tone="warning">Waiting on you</Badge><span>hosted</span><span>12m</span></>}
          />
        </Listbox>
      </div>
      <span class="ds-tag">.b-item[data-highlighted] keyboard focus · [data-selected] multi-select (X) · 40px rows</span>
    </Section>
  );
}

function Display() {
  return (
    <Section title="Display">
      <Grid columns={3}>
        <Cell title="Avatar" note="AvatarFallback · data-size sm | lg | xl · data-agent">
          <div class="b-row b-wrap">
            <Avatar name="mira" initials="M" color={1} />
            <Avatar name="jonas" initials="J" size="lg" color={2} />
            <Avatar name="aiko" initials="A" size="xl" color={3} />
            <Avatar name="Claude Code" initials="CC" size="lg" agent />
            <AvatarStack>
              <Avatar name="jonas" initials="J" color={2} />
              <Avatar name="aiko" initials="A" color={3} />
              <Avatar name="lea" initials="L" color={5} />
            </AvatarStack>
          </div>
          <p class="b-muted">People are round, agents are square. An agent acting for someone shows both:</p>
          <div class="b-row">
            <Avatar name="Claude Code" initials="CC" agent /> on behalf of <Avatar name="mira" initials="M" color={1} />
          </div>
        </Cell>
        <Cell title="Badge, pill, label" note=".b-badge[data-tone] states · .b-pill labels and properties">
          <div class="b-row b-wrap">
            <Badge tone="success"><StatusIcon status="open" /> Open</Badge>
            <Badge><StatusIcon status="draft" /> Draft</Badge>
            <Badge tone="accent"><StatusIcon status="merged" /> Merged</Badge>
            <Badge tone="danger"><StatusIcon status="closed" /> Closed</Badge>
            <Badge tone="accent"><StatusIcon status="queued" /> Queued · 3</Badge>
          </div>
          <div class="b-row b-wrap">
            <Pill tone="accent">merge-queue</Pill><Pill tone="danger">bug</Pill><Pill tone="info">perf</Pill><Pill>Cycle 24</Pill>
          </div>
        </Cell>
        <Cell title="Progress and meter" note="Progress · Meter · --progress-value, --meter-value">
          <Progress label="Bisecting batch 2" value={1} max={2} format={(value) => `${value} of 2`} />
          <Progress label="Cloning repository" />
          <Meter label="Session context" value={62} max={100} format={(value) => `${value}%`} tone="warning" />
        </Cell>
      </Grid>
    </Section>
  );
}

function DiffLine(props: {
  number: number;
  change?: "add" | "delete";
  hasThread?: boolean;
  children: JSX.Element;
}) {
  return (
    <div class={props.change === "add" ? "b-ln a" : props.change === "delete" ? "b-ln d" : "b-ln"}
      style={{ "box-shadow": props.hasThread ? "inset 2px 0 var(--b-accent)" : undefined }}
    >
      <span class="n">{props.number}</span>
      <span class="s">{props.change === "add" ? "+" : props.change === "delete" ? "−" : ""}</span>
      <span style={{ "white-space": "pre-wrap", "overflow-wrap": "anywhere", "min-width": 0 }}>{props.children}</span>
    </div>
  );
}

function DiffExample() {
  return (
    <Cell title="Diff and review thread" note=".b-ln.a/.d · ins/del word diff · .b-thread under the line">
      <div class="b-diff" role="group" aria-label="Diff for queue/batcher.rs">
        <div class="b-diff-file">
          <span>queue/batcher.rs</span>
          <span class="b-spacer"><span class="ok">+15</span> <span class="bad">−4</span></span>
          <Checkbox label="Viewed" />
        </div>
        <div class="b-hunk">@@ -44,3 +44,5 @@ fn next_batch(&amp;mut self)</div>
        <DiffLine number={44} change="delete">
          {"    return Batch { changes: "}<del>pending[..1].to_vec()</del>{" };"}
        </DiffLine>
        <DiffLine number={44} change="add">{"    let mut batch = "}<ins>Batch::default()</ins>;</DiffLine>
        <DiffLine number={45} change="add" hasThread>{"    let mut touched = HashSet::new();"}</DiffLine>
        <article class="b-thread" aria-label="Review thread">
          <div class="b-comment">
            <Avatar name="jonas" initials="J" color={2} decorative />
            <div class="b-comment-body">
              <span><b>jonas</b> <span class="b-faint">· 38m</span></span>
              <p>Does order hold for changes touching the same file?</p>
            </div>
          </div>
        </article>
        <DiffLine number={46}>{"    for change in pending {"}</DiffLine>
      </div>
    </Cell>
  );
}

const checks = [
  { name: "build", status: "passed", label: "Passed", duration: "1m 12s" },
  { name: "unit", status: "passed", label: "Passed", duration: "48s" },
  { name: "e2e-queue", status: "running", label: "Running", detail: "running on runner-2", duration: "4m 02s" },
  { name: "lint", status: "failed", label: "Failed", detail: "3 errors", duration: "22s" },
  { name: "integration", status: "pending", label: "Waiting", detail: "queue only", duration: "−" },
  { name: "docs-preview", status: "skipped", label: "Skipped", detail: "no docs changed", duration: "−" },
] as const;

function ActivityExamples() {
  return (
    <Cell title="Checks" note="Timeline · data-current · data-last · connector">
      <ul class="b-card" role="list" aria-label="Pipeline checks" style={{ margin: 0, padding: 0, "list-style": "none" }}>
        <For each={checks}>{(check) => (
          <li class="b-check">
            <StatusIcon status={check.status} label={check.label} />
            <span class="b-mono">{check.name}</span>
            {"detail" in check && <span class="b-faint">{check.detail}</span>}
            <span class="t">{check.duration}</span>
          </li>
        )}</For>
      </ul>
      <h3 class="b-h3">Timeline</h3>
      <ol data-slot="timeline" role="list" aria-label="Pull request activity">
        <li data-slot="timeline-item">
          <span data-slot="timeline-marker"><Avatar name="mira" initials="M" color={1} decorative /></span>
          <span data-slot="timeline-title"><b>mira</b> opened this · yesterday</span>
          <span data-slot="timeline-connector" aria-hidden="true" />
        </li>
        <li data-slot="timeline-item">
          <span data-slot="timeline-marker"><Icon name="plus" size="sm" /></span>
          <span data-slot="timeline-title">4 commits pushed</span>
          <span data-slot="timeline-connector" aria-hidden="true" />
        </li>
        <li data-slot="timeline-item" data-current="" data-last="" aria-current="step">
          <span data-slot="timeline-marker"><StatusIcon status="queued" /></span>
          <span data-slot="timeline-title"><b>jonas</b> added this to the merge queue · 2m</span>
        </li>
      </ol>
    </Cell>
  );
}

function Feedback() {
  return (
    <Section title="Feedback" note="banners, empty states, skeletons">
      <Grid columns={2}>
        <Cell note="components/banner.tsx · data-tone · .flat for full-width page banners">
          <Banner tone="warning" title="The queue is paused." icon={<Icon name="pause" />}
            action={<Button size="sm">Resume</Button>}>Changes keep testing but nothing merges.</Banner>
          <Banner tone="danger" title="main is failing." icon={<Icon name="warning" />}
            action={<Button size="sm">Open run</Button>}>e2e-queue broke after #1265.</Banner>
          <Banner tone="info" action={<Button size="sm">Update branch</Button>}>This branch is 3 commits behind main.</Banner>
          <Banner tone="accent" layout="flat">Claude Code is working on this issue in <Link href="#list-rows">s-2304</Link>.</Banner>
        </Cell>
        <Cell note="components/empty-state.tsx · skeleton rows match the layout of the list">
          <EmptyState title="Inbox zero" icon={<Icon name="inbox" />}
            actions={<Button>See everything <Kbd label="⇧A" /></Button>}
          >Reviews, mentions and agent requests land here.</EmptyState>
          <div class="b-stack" role="group" aria-label="Loading rows" aria-busy="true">
            <For each={["1", ".7"]}>{(flex) => (
              <div class="b-row">
                <Skeleton width="56px" />
                <Skeleton width="14px" height="14px" shape="circle" />
                <Skeleton flex={flex} />
                <Skeleton width="40px" />
              </div>
            )}</For>
          </div>
        </Cell>
      </Grid>
    </Section>
  );
}

export function Data() {
  return (
    <Sheet id="data" eyebrow="src/components/" intro="Braid’s own components for keyboard rows, avatars, status, progress and feedback.">
      <Rows />
      <Display />
      <Grid columns={2}>
        <DiffExample />
        <ActivityExamples />
      </Grid>
      <Feedback />
    </Sheet>
  );
}
