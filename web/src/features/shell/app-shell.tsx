import type { ParentProps } from "solid-js";
import { Sidebar } from "./sidebar";

export function AppShell(props: ParentProps) {
  return (
    <div class="b-shell">
      <Sidebar />
      <main class="b-main">{props.children}</main>
    </div>
  );
}
