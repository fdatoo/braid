import "@ui-sdk/core/layer.css";
import "@ui-sdk/core/web.css";
import "../../src/styles/braid.css";
import { render } from "@solidjs/web";
import { Show, createSignal } from "solid-js";
import { Kbd } from "../../src/components/kbd";
import { Button } from "../../src/components/ui/button";
import { Listbox, ListboxItem } from "../../src/components/ui/listbox";
import { CommandsProvider, useCommands, useCommandScope } from "../../src/features/commands";
import { AppPreferences } from "../../src/features/shell/preferences";

function Subject() {
  const commands = useCommands();
  const [lists, setLists] = createSignal(true);
  const [visits, setVisits] = createSignal(0);
  useCommandScope("global", [{
    id: "queue", label: "Merge queue", shortcut: ["g", "q"], run: () => setVisits((count) => count + 1),
  }]);
  return (
    <>
      <Button onClick={() => { commands.run("command-menu"); }}>
        Open commands <Kbd command="command-menu" />
      </Button>
      <Button onClick={() => { setLists(!lists()); }}>{lists() ? "Hide lists" : "Show lists"}</Button>
      <input aria-label="Draft" />
      <Show when={lists()}>
        <Listbox label="Issues" multiple>
          <ListboxItem value="first" label="First issue">First issue</ListboxItem>
          <ListboxItem value="second" label="Second issue">Second issue</ListboxItem>
          <ListboxItem value="xray" label="X-ray issue">X-ray issue</ListboxItem>
        </Listbox>
        <Listbox label="Pull requests" multiple>
          <ListboxItem value="first-pr" label="First pull request">First pull request</ListboxItem>
        </Listbox>
      </Show>
      <output aria-label="Queue visits">{visits()}</output>
    </>
  );
}

render(
  () => <AppPreferences><CommandsProvider><Subject /></CommandsProvider></AppPreferences>,
  document.getElementById("root")!,
);
