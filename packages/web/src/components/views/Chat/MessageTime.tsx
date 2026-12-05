import { Cell } from "retend";

import { formatDateRelative } from "@/utils/date";

import classes from "./Chat.module.css";

interface MessageTimeProps {
  /** ISO timestamp the message was created at. */
  at: string | Cell<string>;
}

/**
 * When a message was written, at the end of its action row: the time for today's messages, the
 * date and time for older ones. The full date is in the tooltip.
 */
export function MessageTime(props: MessageTimeProps) {
  const { at } = props;
  const iso = Cell.derived(() => (Cell.isCell(at) ? at.get() : at));
  const label = Cell.derived(() => formatDateRelative(iso.get()));
  const full = Cell.derived(() =>
    formatDateRelative(iso.get(), { dateStyle: "full", timeStyle: "short" }),
  );
  return (
    <time {...{ datetime: iso }} title={full} class={classes.messageTime}>
      {label}
    </time>
  );
}
