import { useMatch, useNavigate } from "@solidjs/router";
import { Icon } from "../../components/icon";
import { useCommandScope } from "../commands";

const inboxPath = "/inbox";

export function Sidebar() {
  const home = useMatch(() => "/");
  const inbox = useMatch(() => inboxPath);
  const navigate = useNavigate();
  useCommandScope("global", [{
    id: "go-to-inbox",
    label: "Go to Inbox",
    shortcut: ["g", "i"],
    run: () => navigate(inboxPath),
  }]);

  return (
    <nav class="b-sidebar" aria-label="Workspace">
      <div class="b-ws">
        <svg viewBox="0 0 20 20" width="20" height="20" aria-hidden="true">
          <path
            d="M6 2c0 5 8 5 8 8s-8 3-8 8M14 2c0 5-8 5-8 8s8 3 8 8"
            fill="none"
            stroke="var(--b-accent)"
            stroke-width="2"
            stroke-linecap="round"
          />
        </svg>
        <strong>braid</strong>
      </div>
      <a class="b-nav" href={inboxPath} aria-current={home() || inbox() ? "page" : undefined}>
        <Icon name="inbox" />
        Inbox
      </a>
    </nav>
  );
}
