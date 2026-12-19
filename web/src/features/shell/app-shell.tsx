import type { ParentProps } from "solid-js";
import { CommandsProvider } from "../commands";
import { Sidebar } from "./sidebar";

export function AppShell(props: ParentProps) {
  return (
    <CommandsProvider>
      <div class="b-shell">
        <Sidebar />
        <main class="b-main">{props.children}</main>
      </div>
    </CommandsProvider>
  );
}
