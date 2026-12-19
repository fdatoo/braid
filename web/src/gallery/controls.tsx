import { useLocation } from "@solidjs/router";
import { createSignal, For, onCleanup, onSettled } from "solid-js";
import { Icon } from "../components/icon";
import { Kbd } from "../components/kbd";
import { Button } from "../components/ui/button";
import { Checkbox } from "../components/ui/checkbox";
import { Collapsible } from "../components/ui/collapsible";
import { Field } from "../components/ui/field";
import { Input, InputGroup } from "../components/ui/input";
import { Pagination } from "../components/ui/pagination";
import { RadioGroup } from "../components/ui/radio";
import { SegmentedControl } from "../components/ui/segmented-control";
import { Select } from "../components/ui/select";
import { Switch } from "../components/ui/switch";
import { Tabs } from "../components/ui/tabs";
import { Textarea } from "../components/ui/textarea";
import { Toggle, ToggleGroup } from "../components/ui/toggle";
import { TokenInput, type Token } from "../components/ui/token-input";
import { Toolbar, ToolbarButton, ToolbarSeparator } from "../components/ui/toolbar";
import { Tree } from "../components/ui/tree";
import { Cell, galleryRoot, Grid, Section, Sheet } from "./sheet";

function Buttons() {
  const [pending, setPending] = createSignal(false);
  let mergeExample: HTMLSpanElement | undefined;
  let resolveMerge: (() => void) | undefined;
  function startMerge() {
    const action = Promise.withResolvers<void>();
    resolveMerge = action.resolve;
    setPending(true);
    return action.promise;
  }
  function finishMerge() {
    resolveMerge?.();
    resolveMerge = undefined;
    setPending(false);
  }
  // Start the wrapper's real async action without stealing keyboard focus.
  onSettled(() => { mergeExample?.querySelector("button")?.click(); });
  onCleanup(() => resolveMerge?.());
  return (
    <Section title="Button" note="@ui-sdk/solid/button · ui/button.tsx">
      <Cell note="data-variant · data-size · data-pending · data-disabled">
        <div class="b-row b-wrap">
          <span class="b-faint" style={{ width: "96px" }}>Variant</span>
          <Button variant="solid">Auto-merge</Button>
          <Button>Request changes</Button>
          <Button variant="ghost">Cancel</Button>
          <Button variant="destructive">Delete repository</Button>
          <Button variant="outline-destructive">Close pull request</Button>
        </div>
        <div class="b-row b-wrap">
          <span class="b-faint" style={{ width: "96px" }}>Size</span>
          <Button size="sm">Small 24</Button>
          <Button size="md">Medium 28</Button>
          <Button size="lg" variant="solid">Large 36</Button>
          <Button size="sm" iconOnly label="Add" variant="ghost"><Icon name="plus" size="sm" /></Button>
        </div>
        <div class="b-row b-wrap">
          <span class="b-faint" style={{ width: "96px" }}>State</span>
          <Button variant="solid">Default</Button>
          <span data-gallery-state="hover" style={{ display: "inline-flex", filter: "brightness(1.08)" }}>
            <Button variant="solid">Hover</Button>
          </span>
          <span data-gallery-state="focus-visible" style={{
            display: "inline-flex", outline: "2px solid var(--b-accent)", "outline-offset": "2px",
            "border-radius": "var(--b-r-md)",
          }}>
            <Button variant="solid">Focus visible</Button>
          </span>
          <span ref={mergeExample}><Button variant="solid" onClick={startMerge}>Merging</Button></span>
          <Button disabled={!pending()} onClick={finishMerge}>Finish merge</Button>
          <Button variant="solid" disabled>Disabled</Button>
          <Button>With shortcut <Kbd label="⌘⏎" /></Button>
          <Button><Icon name="check" size="sm" /> With icon</Button>
        </div>
      </Cell>
    </Section>
  );
}

function Fields() {
  return (
    <Section title="Field, Input, Textarea" note="@ui-sdk/solid/field · /input · /textarea · ui/field.tsx">
      <Grid columns={4}>
        <Cell note="default">
          <Field label="Repository name" description="Also the clone path.">
            <Input placeholder="my-project" />
          </Field>
        </Cell>
        <Cell note="data-focused preview">
          <div data-gallery-state="focused-field" data-focused="">
            <Field label="Repository name" description="Also the clone path.">
              <Input defaultValue="braid-cli" />
            </Field>
          </div>
        </Cell>
        <Cell note="data-invalid · FieldError">
          <Field label="Repository name" error="braid already exists in jonas.">
            <Input defaultValue="braid" />
          </Field>
        </Cell>
        <Cell note="data-readonly">
          <Field label="Clone URL" description="Read-only.">
            <Input defaultValue="ssh://git@braid.local/jonas/braid" readOnly />
          </Field>
        </Cell>
        <Cell note="InputGroup">
          <Field label="Search">
            <InputGroup end={<Kbd label="/" />}>
              <Input type="search" placeholder="Filter by title, id or label" />
            </InputGroup>
          </Field>
        </Cell>
        <Cell note="Textarea · grows with content">
          <Field label="Description">
            <Textarea placeholder="What changes, and why. Markdown works." />
          </Field>
        </Cell>
        <Cell note="SelectTrigger · SelectValue">
          <Field label="Default branch">
            <Select label="Default branch" defaultValue="main"
              options={[{ value: "main", label: "main" }, { value: "develop", label: "develop" }]}
            />
          </Field>
          <Field label="Visibility">
            <Select label="Visibility" placeholder="Choose…"
              options={[{ value: "public", label: "Public" }, { value: "private", label: "Private" }]}
            />
          </Field>
        </Cell>
      </Grid>
    </Section>
  );
}

const checks = ["build", "lint", "unit"];
const checkToken = (label: string): Token => ({ type: "check", value: label, label });

function Tokens() {
  return (
    <Section title="Token input" note="@ui-sdk/solid/token-input · labels, reviewers, branch patterns">
      <Grid columns={2}>
        <Cell note="TokenInput · TokenInputToken[data-selected | data-unresolved]">
          <Field label="Labels" description="Dashed: no label by that name yet.">
            <TokenInput placeholder="Add label" defaultValue={[
              { type: "label", value: "merge-queue", label: "merge-queue" },
              { type: "label", value: "perf", label: "perf" },
              { type: "label", value: "bisekt", label: "bisekt", status: "unresolved" },
            ]} tokenIcon={(token) => token.status === "unresolved" ? undefined : (
              <span class="b-dot" aria-hidden="true"
                style={{ background: token.value === "perf" ? "var(--b-info)" : "var(--b-accent)" }}
              />
            )} />
          </Field>
        </Cell>
        <Cell note="TokenInput with monospace checks">
          <Field label="Required checks before queueing">
            <TokenInput mono defaultValue={checks.map(checkToken)} codec={{
              format: (token) => token.label,
              parse: (text) => text.split(/(\s+)/).map((word) => checks.includes(word) ? checkToken(word) : word),
            }} />
          </Field>
        </Cell>
      </Grid>
    </Section>
  );
}

function Choices() {
  return (
    <Section title="Choices" note="@ui-sdk/solid/checkbox · /radio · /switch · /segmented-control · /toggle">
      <Grid columns={4}>
        <Cell note="Checkbox · CheckboxIndicator">
          <Checkbox label="Viewed" defaultChecked />
          <Checkbox label="Viewed" />
          <Checkbox label="Select all" defaultChecked="indeterminate" />
        </Cell>
        <Cell note="RadioGroup · Radio">
          <RadioGroup label="Merge method" defaultValue="squash" options={[
            { value: "squash", label: "Squash", description: "One commit on main" },
            { value: "rebase", label: "Rebase", description: "Keep each commit" },
            { value: "merge", label: "Merge commit" },
          ]} />
        </Cell>
        <Cell note="Switch · SwitchThumb">
          <div class="b-prop"><span>Retry a failed check once</span><Switch label="Retry a failed check once" defaultChecked /></div>
          <div class="b-prop"><span>Dry run</span><Switch label="Dry run" /></div>
          <div class="b-prop"><span>Require signed commits</span><Switch label="Require signed commits" disabled /></div>
        </Cell>
        <Cell note="SegmentedControl · ToggleGroup · Toggle[data-pressed]">
          <SegmentedControl label="Diff view" defaultValue="unified" options={[
            { label: "Unified", value: "unified" }, { label: "Split", value: "split" },
          ]} />
          <ToggleGroup label="Show" multiple defaultValue={["whitespace"]}>
            <Toggle value="whitespace">Whitespace</Toggle>
            <Toggle value="blame">Blame</Toggle>
          </ToggleGroup>
        </Cell>
      </Grid>
    </Section>
  );
}

function Navigation() {
  const location = useLocation();
  const pageCount = 41;
  const currentPage = () => {
    const page = Number(new URLSearchParams(location.search).get("page"));
    return Number.isInteger(page) && page >= 1 && page <= pageCount ? page : 2;
  };
  const [suggesting, setSuggesting] = createSignal(true);
  return (
    <Section title="Navigation" note="@ui-sdk/solid/tabs · /toolbar · /pagination · /collapsible · /tree">
      <Grid columns={2}>
        <Cell note="Tabs · TabsList · TabsTab[data-selected] · TabsIndicator">
          <Tabs label="Pull request sections" defaultValue="files" tabs={[
            { value: "conversation", label: "Conversation", count: 6, panel: () => <p>6 comments</p> },
            { value: "files", label: "Files", count: 4, panel: () => <p>4 changed files</p> },
            { value: "commits", label: "Commits", count: 4, panel: () => <p>4 commits</p> },
            { value: "checks", label: "Checks", count: "5/6", panel: () => <p>5 of 6 checks passed</p> },
          ]} />
        </Cell>
        <Cell note="Toolbar · ToolbarButton · ToolbarSeparator">
          <Toolbar label="Formatting">
            <ToolbarButton label="Bold"><b>B</b></ToolbarButton>
            <ToolbarButton label="Italic"><i>I</i></ToolbarButton>
            <ToolbarButton label="Code"><span aria-hidden="true">&lt;/&gt;</span></ToolbarButton>
            <ToolbarSeparator />
            <ToolbarButton label="Link">Link</ToolbarButton>
            <ToolbarButton pressed={suggesting()} onClick={() => setSuggesting((value) => !value)}>Suggest</ToolbarButton>
          </Toolbar>
        </Cell>
        <Cell note="Pagination · commit history">
          <Pagination label="Commits pages" pageCount={pageCount} page={currentPage()}
            getHref={(page) => `${galleryRoot}/controls?page=${page}`}
          />
        </Cell>
        <Cell note="Tree · TreeItem · --tree-level drives indent">
          <Collapsible label="Files" defaultOpen>
            <Tree label="Files" defaultExpanded={["queue"]} defaultValue="batcher.rs" items={[
              { value: "queue", label: "queue", children: [
                { value: "batcher.rs", label: "batcher.rs" }, { value: "bisect.rs", label: "bisect.rs" },
              ] },
              { value: "web", label: "web", children: [{ value: "app.tsx", label: "app.tsx" }] },
            ]} />
          </Collapsible>
        </Cell>
      </Grid>
    </Section>
  );
}

export function Controls() {
  return (
    <Sheet id="controls" eyebrow="@ui-sdk/solid primitives" intro={
      <>Wrappers live in <code>src/components/ui/</code>. Behaviour, focus and ARIA come from ui-sdk.</>
    }>
      <Buttons />
      <Fields />
      <Tokens />
      <Choices />
      <Navigation />
      <Section title="Keyboard" note="@ui-sdk/solid/shortcuts · components/kbd.tsx">
        <Cell>
          <div class="b-row b-wrap">
            <Kbd label="⌘K" /><Kbd label="C" /><Kbd label="G" /><span class="b-faint">then</span><Kbd label="Q" />
            <For each={["⌘⏎", "Esc", "Tab", "J", "K"]}>{(key) => <Kbd label={key} />}</For>
          </div>
          <p class="b-muted">Command actions register their shortcut once and use the same binding for the hint.</p>
        </Cell>
      </Section>
    </Sheet>
  );
}
