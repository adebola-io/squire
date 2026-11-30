import { Cell, For, If } from "retend";
import { Button, FadeScroll, Icon, SearchInput, Tabs, ViewHeader } from "squire-ui";

import { LoadingState } from "@/components/ui/LoadingState";
import type { RoutineTab } from "@/platform/desktopEvents";
import { useRoutines } from "@/scopes/RoutinesScope";

import { RoutineRow } from "./RoutineRow";
import { RoutinesEmptyState } from "./RoutinesEmptyState";

import classes from "./Routines.module.css";

const ROUTINE_TABS = [
  { value: "active" as const, label: "Active" },
  { value: "archived" as const, label: "Archived" },
];

function RoutinesListBody() {
  const {
    routines,
    hasMore,
    loaded,
    switching,
    loading,
    loadingMore,
    listError,
    refresh,
    loadMore,
  } = useRoutines();

  const initialLoad = Cell.derived(() => !loaded.get() && !switching.get() && loading.get());
  const failed = Cell.derived(() => listError.get() !== null && routines.get().length === 0);
  const showLoadingOrError = Cell.derived(() => initialLoad.get() || failed.get());
  const isEmpty = Cell.derived(() => loaded.get() && routines.get().length === 0);
  // A row reads its routine once, so a changed routine gets a new row rather than a stale one.
  const rows = Cell.derived(() =>
    routines.get().map((item) => ({ ...item, rowKey: `${item.key}@${item.routine.rev}` })),
  );

  return If(showLoadingOrError, {
    true: () => (
      <div class={classes.listState}>
        <LoadingState region label="Loading routines…" error={listError} onRetry={refresh} />
      </div>
    ),
    false: () =>
      If(isEmpty, {
        true: () => <RoutinesEmptyState />,
        false: () => (
          <FadeScroll class={classes.listScroll}>
            <ul aria-label="Routines" class={classes.list}>
              {For(
                rows,
                (item) => (
                  <RoutineRow item={item} />
                ),
                { key: "rowKey" },
              )}
            </ul>
            {If(hasMore, () => (
              <footer class={classes.listFoot}>
                <Button
                  variant="outline"
                  loading={loadingMore}
                  class={classes.actionButton}
                  onClick={loadMore}
                >
                  <Icon name="arrowDown" aria-hidden="true" />
                  <span>Load more</span>
                </Button>
              </footer>
            ))}
          </FadeScroll>
        ),
      }),
  });
}

export function RoutinesList() {
  const { tab, setTab, search, openCreate } = useRoutines();
  const handleTabChange = (next: RoutineTab) => {
    Cell.batch(() => {
      setTab(next);
      search.set("");
    });
  };
  const handleCreate = () => openCreate();

  return (
    <section class={classes.page}>
      <header class={classes.head}>
        <ViewHeader title="Routines" />
        <Button
          title="New routine"
          aria-label="New routine"
          class={classes.newRoutineButton}
          onClick={handleCreate}
        >
          <Icon name="plus" aria-hidden="true" class={classes.newRoutinePlus} />
          <span class={classes.newRoutineLabel}>New routine</span>
        </Button>
      </header>
      <div class={classes.pagePanel}>
        <Tabs<RoutineTab>
          label="Routine views"
          tabs={ROUTINE_TABS}
          value={tab}
          class={classes.pageTabs}
          onChange={handleTabChange}
        />
        <SearchInput model={search} placeholder="Search routines" label="Search routines" />
        <RoutinesListBody />
      </div>
    </section>
  );
}
