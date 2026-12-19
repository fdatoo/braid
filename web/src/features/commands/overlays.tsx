import type { JSX } from "@solidjs/web";
import { For, Show, createSignal } from "solid-js";
import { Icon } from "../../components/icon";
import { Kbd } from "../../components/kbd";
import {
  Command, CommandEmpty, CommandGroup, CommandGroupLabel, CommandInput, CommandItem,
  CommandItemText, CommandList, CommandStatus,
} from "../../components/ui/command";
import { Dialog, DialogClose, DialogContent, DialogTitle } from "../../components/ui/dialog";
import { Input, InputGroup } from "../../components/ui/input";
import { scopeLabels, type CommandScope } from "./registry";
import { CommandsContext, createCommands, useCommands, useCommandScope } from "./scope";
import { useShortcut } from "./shortcuts";

const scopes = Object.keys(scopeLabels) as CommandScope[];
const menuId = "command-menu";
const helpId = "keyboard-shortcuts";
const searchTarget = "[data-slot=command-input], [aria-label='Filter shortcuts']";

/** Mount once around the shell and its route content, not once per route. */
export function CommandsProvider(props: { children: JSX.Element }) {
  return (
    <CommandsContext value={createCommands()}>
      <CommandOverlays />
      {props.children}
    </CommandsContext>
  );
}

function CommandOverlays() {
  const [overlay, setOverlay] = createSignal<"menu" | "help" | null>(null);
  const commands = useCommands();
  let content: HTMLDivElement | undefined;
  useCommandScope("global", [
    { id: menuId, label: "Command menu", shortcut: ["mod+k"], run: () => setOverlay("menu") },
    { id: helpId, label: "Keyboard shortcuts", shortcut: ["?"], run: () => setOverlay("help") },
  ]);
  useShortcut();

  function run(id: string) {
    const item = commands.get(id);
    if (!item || item.disabled?.()) return;
    if (id !== helpId) setOverlay(null);
    commands.run(id);
    if (id === helpId) queueMicrotask(() => content?.querySelector<HTMLElement>(searchTarget)?.focus());
  }

  return (
    <Dialog open={overlay() !== null} onOpenChange={(open) => { if (!open) setOverlay(null); }}>
      <DialogContent
        ref={(node) => { content = node; }}
        aria-label={overlay() === "menu" ? "Command menu" : undefined}
        initialFocus={searchTarget}
        style={{
          padding: 0, gap: 0,
          width: overlay() === "menu" ? "min(640px, calc(100% - 2rem))" : "min(820px, calc(100% - 2rem))",
          "max-height": "calc(100dvh - 2rem)", overflow: "auto",
          ...(overlay() === "menu" ? { border: 0, background: "transparent", "box-shadow": "none" } : {}),
        }}
      >
        <Show when={overlay() === "menu"}>
          <Command onAction={run}>
            <div class="b-row" style={{ gap: 0, "border-bottom": "1px solid var(--b-line)" }}>
              <CommandInput aria-label="Search commands" placeholder="Search commands" style={{ border: 0 }} />
              <DialogClose aria-label="Close command menu" data-variant="ghost" data-size="sm" style={{ "margin-right": "14px" }}>
                <Kbd label="Esc" />
              </DialogClose>
            </div>
            <CommandList>
              <For each={scopes}>{(scope) => {
                const items = () => commands.entries().filter((entry) => entry.scope === scope && entry.id !== menuId);
                return (
                  <Show when={items().length}>
                    <CommandGroup>
                      <CommandGroupLabel>{scopeLabels[scope]}</CommandGroupLabel>
                      <For each={items()}>{(entry) => (
                        <CommandItem value={entry.id} label={entry.label} disabled={entry.disabled?.()}>
                          <CommandItemText />
                          <span data-slot="command-shortcut" aria-hidden="true"><Kbd command={entry.id} /></span>
                        </CommandItem>
                      )}</For>
                    </CommandGroup>
                  </Show>
                );
              }}</For>
            </CommandList>
            <CommandEmpty>No matching commands</CommandEmpty>
            <CommandStatus>
              <span><Kbd label="↑" /><Kbd label="↓" /> move</span>
              <span><Kbd label="↵" /> run</span>
            </CommandStatus>
          </Command>
        </Show>
        <Show when={overlay() === "help"}><ShortcutsDialog /></Show>
      </DialogContent>
    </Dialog>
  );
}

function ShortcutsDialog() {
  const commands = useCommands();
  const [filter, setFilter] = createSignal("");
  const matches = () => {
    const query = filter().trim().toLowerCase();
    return commands.entries().filter((entry) => (
      `${entry.label} ${scopeLabels[entry.scope]}`.toLowerCase().includes(query)
    ));
  };
  return (
    <>
      <div class="b-dialog-head" style={{
        "flex-wrap": "wrap", "padding-bottom": "12px", "border-bottom": "1px solid var(--b-line)",
      }}>
        <DialogTitle>Keyboard shortcuts</DialogTitle>
        <div style={{ "max-width": "220px", "margin-left": "auto" }}>
          <InputGroup>
            <Input label="Filter shortcuts" placeholder="Filter" value={filter()} onValueChange={setFilter} />
          </InputGroup>
        </div>
        <DialogClose aria-label="Close keyboard shortcuts" data-variant="ghost" data-icon="" data-size="sm">
          <Icon name="close" />
        </DialogClose>
      </div>
      <div style={{
        display: "grid", "grid-template-columns": "repeat(auto-fit, minmax(min(200px, 100%), 1fr))",
        gap: "4px 28px", padding: "16px 20px 20px",
      }}>
        <For each={scopes}>{(scope) => {
          const items = () => matches().filter((entry) => entry.scope === scope);
          return (
            <Show when={items().length}>
              <section class="b-stack" aria-label={scopeLabels[scope]} style={{ gap: "2px" }}>
                <h3 class="b-eyebrow" style={{ "padding-bottom": "6px" }}>{scopeLabels[scope]}</h3>
                <For each={items()}>{(entry) => (
                  <div class="b-prop">
                    <span>{entry.label}</span><span><Kbd command={entry.id} /></span>
                  </div>
                )}</For>
              </section>
            </Show>
          );
        }}</For>
        <Show when={!matches().length}><p role="status">No matching shortcuts</p></Show>
      </div>
    </>
  );
}
