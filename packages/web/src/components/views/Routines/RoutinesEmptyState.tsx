import { Cell } from "retend";
import { EmptyScreen } from "squire-ui";

import { useRoutines } from "@/scopes/RoutinesScope";

import classes from "./Routines.module.css";

/** The page header's New routine button is the next action, so the empty state only says why
 * the list is empty. */
export function RoutinesEmptyState() {
  const { tab, search } = useRoutines();
  const hasSearch = Cell.derived(() => search.get().trim().length > 0);
  const isActiveTab = Cell.derived(() => tab.get() === "active");

  const text = Cell.derived(() => {
    if (hasSearch.get()) return "No routines match your search.";
    return isActiveTab.get() ? "No routines yet." : "No archived routines.";
  });
  const icon = Cell.derived(() => {
    if (hasSearch.get()) return "search" as const;
    return isActiveTab.get() ? ("routine" as const) : ("archive" as const);
  });

  return (
    <div class={classes.emptyState}>
      <EmptyScreen icon={icon} text={text} />
    </div>
  );
}
