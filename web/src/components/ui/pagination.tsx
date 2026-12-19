import {
  Pagination as SdkPagination, PaginationEllipsis, PaginationItem, PaginationLink,
  PaginationList, PaginationNext, PaginationPrevious,
} from "@ui-sdk/solid/pagination";
import { For } from "solid-js";
import { ControlIcon } from "./control-icon";

type PaginationProps = {
  label: string;
  pageCount: number;
  page?: number;
  defaultPage?: number;
  onPageChange?: (page: number) => void;
  getHref: (page: number) => string;
};

export function Pagination(props: PaginationProps) {
  return (
    <SdkPagination
      aria-label={props.label}
      pageCount={props.pageCount}
      page={props.page}
      defaultPage={props.defaultPage}
      onPageChange={props.onPageChange}
      getHref={props.getHref}
    >
      <PaginationList style={{ gap: "4px" }}>
        {({ items }) => (
          <>
            <PaginationItem>
              <PaginationPrevious><ControlIcon name="previous" /> Newer</PaginationPrevious>
            </PaginationItem>
            <For each={items}>
              {(item) => (
                <PaginationItem>
                  {typeof item === "number" ? <PaginationLink page={item} /> : <PaginationEllipsis />}
                </PaginationItem>
              )}
            </For>
            <PaginationItem>
              <PaginationNext>Older <ControlIcon name="next" /></PaginationNext>
            </PaginationItem>
          </>
        )}
      </PaginationList>
    </SdkPagination>
  );
}
