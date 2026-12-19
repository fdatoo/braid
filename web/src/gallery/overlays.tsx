import { createSignal, For, onCleanup } from "solid-js";
import { Avatar } from "../components/avatar";
import { Badge } from "../components/badge";
import { Icon } from "../components/icon";
import { Kbd } from "../components/kbd";
import { AlertDialog } from "../components/ui/alert-dialog";
import { Button } from "../components/ui/button";
import { Checkbox } from "../components/ui/checkbox";
import { Combobox, ComboboxCreate, ComboboxGroup, ComboboxGroupLabel, ComboboxItem } from "../components/ui/combobox";
import {
  Command, CommandEmpty, CommandGroup, CommandGroupLabel, CommandInput, CommandItem,
  CommandItemText, CommandList, CommandShortcut, CommandStatus,
} from "../components/ui/command";
import { Dialog, DialogClose, DialogContent, DialogTitle, DialogTrigger } from "../components/ui/dialog";
import { Drawer, DrawerClose, DrawerContent, DrawerDescription, DrawerTitle, DrawerTrigger } from "../components/ui/drawer";
import { Input } from "../components/ui/input";
import {
  Menu, MenuCheckboxItem, MenuContent, MenuGroup, MenuGroupLabel, MenuItem, MenuItemIndicator,
  MenuSeparator, MenuShortcut, MenuSub, MenuSubContent, MenuSubTrigger, MenuTrigger,
} from "../components/ui/menu";
import { Popover, PopoverClose, PopoverContent, PopoverTitle, PopoverTrigger } from "../components/ui/popover";
import { Select } from "../components/ui/select";
import { Switch } from "../components/ui/switch";
import { Textarea } from "../components/ui/textarea";
import { createToaster, ToastRegion } from "../components/ui/toast";
import { Tooltip, TooltipContent, TooltipShortcut, TooltipTrigger } from "../components/ui/tooltip";
import { Cell, Grid, Section, Sheet } from "./sheet";

function MenuExample() {
  return (
    <Cell title="Menu" note="MenuItem[data-highlighted | data-destructive] · MenuCheckboxItem · MenuSub · MenuShortcut">
      <div class="b-row">
        <Menu>
          <MenuTrigger data-variant="">Pull request actions</MenuTrigger>
          <MenuContent aria-label="Pull request actions" align="start">
            <MenuItem value="copy" shortcut="mod+shift+.">Copy checkout command <MenuShortcut /></MenuItem>
            <MenuItem value="branch">Change target branch</MenuItem>
            <MenuSub>
              <MenuSubTrigger>Start a session… <Icon name="next" size="sm" /></MenuSubTrigger>
              <MenuSubContent aria-label="Start a session">
                <MenuItem value="claude">Claude Code</MenuItem>
                <MenuItem value="codex">Codex</MenuItem>
              </MenuSubContent>
            </MenuSub>
            <MenuSeparator />
            <MenuGroup>
              <MenuGroupLabel>Notifications</MenuGroupLabel>
              <MenuCheckboxItem value="subscribed" defaultChecked>
                Subscribed <MenuItemIndicator><Icon name="check" size="sm" /></MenuItemIndicator>
              </MenuCheckboxItem>
            </MenuGroup>
            <MenuSeparator />
            <MenuItem value="close" destructive>Close pull request</MenuItem>
          </MenuContent>
        </Menu>
      </div>
    </Cell>
  );
}

function AssigneeExample() {
  const [invited, setInvited] = createSignal("");
  const [assignee, setAssignee] = createSignal<string | null>("lea");
  const assigneeLabel = (value: string) => value === "claude-code" ? "Claude Code" : value;
  const selectionLabel = () => assigneeLabel(assignee() ?? "");
  return (
    <Cell title="Combobox" note="ComboboxInput · ComboboxGroup · ComboboxItem · ComboboxCreate">
      <div class="b-row">
        <Combobox label={selectionLabel() ? `Assign to: ${selectionLabel()}` : "Assign to"}
          searchPlaceholder="Assign to…" value={assignee()} onValueChange={setAssignee} itemToLabel={assigneeLabel}
        >
          <ComboboxGroup>
            <ComboboxGroupLabel>Agents</ComboboxGroupLabel>
            <ComboboxItem value="claude-code" label="Claude Code">
              <Avatar name="Claude Code" initials="CC" agent decorative />
              <span class="b-faint">hosted</span>
            </ComboboxItem>
          </ComboboxGroup>
          <ComboboxGroup>
            <ComboboxGroupLabel>People</ComboboxGroupLabel>
            <ComboboxItem value="lea" label="lea"><Avatar name="lea" initials="L" color={5} decorative /></ComboboxItem>
          </ComboboxGroup>
          <ComboboxCreate onCreate={setInvited}>
            {(state) => <>Invite “{state.query}”</>}
          </ComboboxCreate>
        </Combobox>
      </div>
      <p class="b-muted" role="status">{invited() ? `Invitation preview: ${invited()}` : ""}</p>
    </Cell>
  );
}

function DisplayExample() {
  return (
    <Cell title="Popover" note="Popover · PopoverTitle · non-modal, focus moves in">
      <div class="b-row">
        <Popover>
          <PopoverTrigger data-variant="">Display</PopoverTrigger>
          <PopoverContent align="start">
            <div class="b-stack">
              <PopoverTitle>Display</PopoverTitle>
              <div class="b-prop">
                <span>Grouping</span><Select label="Grouping" defaultValue="status"
                  options={[{ value: "status", label: "Status" }, { value: "none", label: "None" }]}
                />
              </div>
              <div class="b-prop">
                <span>Ordering</span><Select label="Ordering" defaultValue="priority"
                  options={[{ value: "priority", label: "Priority" }, { value: "updated", label: "Updated" }]}
                />
              </div>
              <div class="b-prop"><span>Show empty groups</span><Switch label="Show empty groups" /></div>
              <PopoverClose>Done</PopoverClose>
            </div>
          </PopoverContent>
        </Popover>
      </div>
    </Cell>
  );
}

function HoverCardExample() {
  return (
    <Cell title="Hover card" note="HoverCard · on @mentions, avatars, refs and issue IDs">
      <div data-slot="hover-card-content" style={{
        width: "min(300px, 100%)", display: "flex", "flex-direction": "column", gap: "8px",
      }}>
        <div class="b-row">
          <Avatar name="mira" initials="M" size="lg" color={1} decorative />
          <div class="b-stack" style={{ gap: 0 }}>
            <b style={{ "font-weight": 500 }}>mira</b>
            <span class="b-faint">Maintainer · braid</span>
          </div>
        </div>
        <span class="b-muted">3 open pull requests · 1 session running</span>
        <span class="b-faint" style={{ "font-size": "var(--b-fs-sm)" }}>Local time <time datetime="14:20">14:20</time></span>
      </div>
    </Cell>
  );
}

const toastSamples = [
  { type: "default", title: "Draft saved", description: "Kept on this device." },
  {
    type: "success", title: "#1284 added to the merge queue", description: "Position 3 · batch 2",
    action: { label: "Undo" },
  },
  {
    type: "error", title: "Couldn't save settings", description: "main moved since you opened the page.",
    action: { label: "Review" },
  },
  { type: "info", title: "Back online", description: "Changes are up to date." },
  { type: "warning", title: "The queue is paused", description: "Changes keep testing but nothing merges." },
  {
    type: "loading", title: "Starting Claude Code…", description: "Checking out BRD-425 on a runner",
    cancel: { label: "Cancel" },
  },
] as const;

function ToastExample() {
  const toaster = createToaster({ duration: Infinity });
  onCleanup(() => toaster.dismiss());
  return (
    <Cell title="Toast" note="ToastRegion bottom-right · Toast[data-type] · ToastAction">
      <div class="b-row b-wrap">
        <For each={toastSamples}>{(sample) => (
          <Button size="sm" label={`Show ${sample.type} toast`}
            onClick={() => { toaster({ ...sample, id: sample.type }); }}
          >{sample.type}</Button>
        )}</For>
        <Button size="sm" onClick={() => toaster.dismiss()}>Clear toasts</Button>
      </div>
      <ToastRegion toaster={toaster} />
    </Cell>
  );
}

function NewIssueExample() {
  return (
    <Cell title="Dialog" note="Dialog · DialogBackdrop · DialogContent · DialogTitle · DialogClose">
      <div class="b-row">
        <Dialog>
          <DialogTrigger data-variant="">New issue</DialogTrigger>
          <DialogContent initialFocus='[data-slot="input"]'>
            <div class="b-dialog-head">
              <span class="b-mono b-faint">braid</span><span class="b-faint" aria-hidden="true">›</span>
              <DialogTitle>New issue</DialogTitle>
              <div class="b-spacer">
                <DialogClose data-variant="ghost" aria-label="Close"><Icon name="close" /></DialogClose>
              </div>
            </div>
            <div class="b-dialog-body b-stack">
              <Input label="Title" placeholder="Issue title" />
              <Textarea label="Description" placeholder="Add description…" />
            </div>
            <div class="b-dialog-foot" style={{ "justify-content": "space-between" }}>
              <Checkbox label="Create more" />
              <DialogClose data-variant="solid">Create issue <Kbd label="⌘⏎" /></DialogClose>
            </div>
          </DialogContent>
        </Dialog>
      </div>
    </Cell>
  );
}

function Commands() {
  const [lastAction, setLastAction] = createSignal("");
  return (
    <Section title="Command" note="CommandInput · CommandList · CommandGroupLabel · CommandItem · CommandShortcut · CommandStatus">
      <Cell>
        <Command defaultQuery="mer" onAction={(value) => setLastAction(value)}>
          <div class="b-row" style={{ "padding-left": "14px" }}>
            <Badge>#1284</Badge>
            <CommandInput aria-label="Search commands" />
          </div>
          <CommandEmpty>No matching commands.</CommandEmpty>
          <CommandList aria-label="Pull request commands">
            <CommandGroup>
              <CommandGroupLabel>This pull request</CommandGroupLabel>
              <CommandItem value="Auto-merge" shortcut="shift+m">
                <CommandItemText>Auto-merge</CommandItemText><CommandShortcut />
              </CommandItem>
              <CommandItem value="Add to merge queue now" label="Add to merge queue now" disabled>
                <CommandItemText>Add to merge queue now</CommandItemText>
                <span class="b-spacer b-faint">Blocked by 1 review</span>
              </CommandItem>
            </CommandGroup>
          </CommandList>
          <CommandStatus>
            <span><Kbd label="↑" /> <Kbd label="↓" /> move</span>
            <span><Kbd label="⏎" /> run</span>
            <span>{lastAction() ? `Selected: ${lastAction()}` : ""}</span>
          </CommandStatus>
        </Command>
      </Cell>
    </Section>
  );
}

export function Overlays() {
  const [stopped, setStopped] = createSignal(false);
  return (
    <Sheet id="overlays" eyebrow="popups share one surface: --b-float, line-2, --b-shadow-pop"
      intro="Open each example to see the real floating surface, keyboard handling and dismissal. Modal examples open one at a time."
    >
      <Section title="Floating surfaces">
        <Grid columns={3}>
          <MenuExample />
          <Cell title="Select and tooltip" note="SelectContent · SelectItemIndicator · TooltipContent · TooltipShortcut">
            <div class="b-row">
              <Select label="Batch failure action" defaultValue="bisect" options={[
                { value: "bisect", label: "Bisect the batch" },
                { value: "eject", label: "Eject the whole batch" },
                { value: "retest", label: "Retest each change alone" },
              ]} />
            </div>
            <div class="b-row">
              <Tooltip>
                <TooltipTrigger data-variant="" aria-label="Copy">Copy</TooltipTrigger>
                <TooltipContent>Copy SHA <TooltipShortcut shortcut="c" /></TooltipContent>
              </Tooltip>
            </div>
          </Cell>
          <AssigneeExample />
          <DisplayExample />
          <HoverCardExample />
          <ToastExample />
        </Grid>
      </Section>
      <Section title="Modal surfaces">
        <Grid columns={2}>
          <NewIssueExample />
          <Cell title="Alert dialog" note="AlertDialog · the safe action gets focus">
            <div class="b-row">
              <AlertDialog trigger="Stop session" title="Stop this session?"
                description="Claude Code loses anything it hasn't pushed. The branch and its 2 commits stay."
                cancelLabel="Keep running" confirmLabel="Stop session" onConfirm={() => { setStopped(true); }}
              />
            </div>
            <p role="status" class="b-muted">{stopped() ? "Session stopped in the preview." : ""}</p>
          </Cell>
          <Cell title="Drawer" note="Drawer · DrawerBackdrop · DrawerContent">
            <div class="b-row">
              <Drawer>
                <DrawerTrigger data-variant="">Batch details</DrawerTrigger>
                <DrawerContent>
                  <div class="b-dialog-head"><DrawerTitle>Batch 2</DrawerTitle></div>
                  <div class="b-dialog-body"><DrawerDescription>Testing 2 changes against main.</DrawerDescription></div>
                  <div class="b-dialog-foot"><DrawerClose>Close</DrawerClose></div>
                </DrawerContent>
              </Drawer>
            </div>
          </Cell>
        </Grid>
      </Section>
      <Commands />
    </Sheet>
  );
}
