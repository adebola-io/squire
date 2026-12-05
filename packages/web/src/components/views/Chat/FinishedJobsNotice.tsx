import { Cell, For } from "retend";
import { Icon } from "squire-ui";

import { formatDateRelative } from "@/utils/date";

import type { Turn } from "./chatModel";

import classes from "./Chat.module.css";

interface FinishedJobsNoticeProps {
  turn: Cell<Turn>;
}

/**
 * Marks a turn that Squire opened because background jobs from an earlier turn finished: one
 * quiet line per job, like the work log's summary, so it does not read as a message.
 */
export function FinishedJobsNotice(props: FinishedJobsNoticeProps) {
  const { turn } = props;
  const items = Cell.derived(() =>
    turn.get().users.flatMap((message) =>
      message.finishedJobs.map((job) => ({
        ...job,
        createdAt: message.createdAt,
      })),
    ),
  );
  return For(
    items,
    (job) => {
      const failed = job.status === "error";
      const icon = failed ? "alert" : "clock";
      const outcome = failed ? "Background job failed" : "Background job finished";
      return (
        <p data-failed={failed} class={classes.finishedJob}>
          <Icon name={icon} aria-hidden="true" class={classes.finishedJobIcon} />
          <span class={classes.finishedJobOutcome}>{outcome}</span>
          <span title={job.label} class={classes.finishedJobLabel}>
            {job.label}
          </span>
          <time {...{ datetime: job.createdAt }} class={classes.finishedJobTime}>
            {formatDateRelative(job.createdAt)}
          </time>
        </p>
      );
    },
    { key: "id" },
  );
}
