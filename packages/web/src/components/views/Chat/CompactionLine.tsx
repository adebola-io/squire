import { If } from "retend";

import classes from "./Chat.module.css";

interface CompactionLineProps {
  /** Writing the summary now, rather than one the chat already has. */
  running?: boolean;
}

/**
 * The chat's place against its context window, drawn as a rule across the column with a short
 * label. It sits in the transcript where compaction happened, so the messages above it are the
 * ones the model now sees only as a summary.
 */
export function CompactionLine(props: CompactionLineProps) {
  const { running } = props;
  return (
    <li data-running={running} class={classes.compactionLine}>
      <span aria-hidden="true" class={classes.compactionRule}></span>
      {If(running, {
        true: () => (
          <span role="status" class={classes.compactionLabel}>
            Compacting previous messages
          </span>
        ),
        false: () => <span class={classes.compactionLabel}>Previous messages compacted</span>,
      })}
      <span aria-hidden="true" class={classes.compactionRule}></span>
    </li>
  );
}

interface RunBoundaryLineProps {
  /** Timestamp and trigger or reply label for the run starting below. */
  label: string;
}

/**
 * A ruled boundary marking where a task run began, matching `CompactionLine` so run boundaries
 * and in-run compaction lines share one visual language in the transcript.
 */
export function RunBoundaryLine(props: RunBoundaryLineProps) {
  const { label } = props;
  return (
    <li class={classes.compactionLine}>
      <span aria-hidden="true" class={classes.compactionRule}></span>
      <span title={label} class={classes.compactionLabel}>
        {label}
      </span>
      <span aria-hidden="true" class={classes.compactionRule}></span>
    </li>
  );
}
