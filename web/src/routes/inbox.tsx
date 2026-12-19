import { EmptyState } from "../components/empty-state";
import { Icon } from "../components/icon";
import { PageHeader } from "../features/shell/page-header";

export default function Inbox() {
  return (
    <>
      <PageHeader title="Inbox" />
      <div style={{ display: "grid", flex: 1 }}>
        <EmptyState title="You're all caught up" icon={<Icon name="inbox" />}>
          Nothing is waiting right now.
        </EmptyState>
      </div>
    </>
  );
}
