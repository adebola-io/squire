import { Cell } from "retend";

import { useVisibleClock } from "@/utils/hooks";

import { formatDuration } from "./chatModel";

import classes from "./Chat.module.css";

interface WorkingElapsedProps {
  startedAt: Cell<number>;
}

/**
 * Time spent so far on the turn, ticking each second. Mounted only while it works, so finished
 * turns keep no clock; hidden from screen readers so the status is not re-announced every tick.
 */
export function WorkingElapsed(props: WorkingElapsedProps) {
  const { startedAt } = props;
  const clock = useVisibleClock(1_000);
  const elapsed = Cell.derived(() =>
    formatDuration(Math.max(0, clock.get().getTime() - startedAt.get())),
  );
  return (
    <span aria-hidden="true" class={classes.workElapsed}>
      <span class={classes.workElapsedDot}>·</span>
      {elapsed}
    </span>
  );
}
