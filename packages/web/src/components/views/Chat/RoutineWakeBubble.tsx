import { Cell, For, If } from "retend";
import { Icon } from "squire-ui";

import type { ConversationMessage, RoutineWakeEvent } from "@/platform/desktopEvents";
import { useChat } from "@/scopes/ChatScope";
import { formatDateRelative } from "@/utils/date";

import type { Turn } from "./chatModel";
import { Collapsible } from "./Collapsible";

import classes from "./Chat.module.css";

interface RoutineWakeItemProps {
  message: ConversationMessage;
}

function eventLineLabel(ev: RoutineWakeEvent): string {
  const parts: string[] = [];
  if (ev.subject) parts.push(ev.subject);
  else parts.push(ev.eventType);
  if (ev.summary && ev.summary !== ev.subject) parts.push(ev.summary);
  return parts.join(" · ");
}

function RoutineWakeItem(props: RoutineWakeItemProps) {
  const { message } = props;
  const { scrollMessageRequest } = useChat();
  const articleRef = Cell.source<HTMLElement | null>(null);
  const info = message.routineWakeInfo;

  scrollMessageRequest.listen((request) => {
    if (request?.id === message.id) {
      articleRef.peek()?.scrollIntoView({ behavior: "smooth", block: "start" });
    }
  });

  const routineName = info?.routineName || "Routine";
  const instruction = info?.instruction?.trim() ?? "";
  const events = (info?.events ?? []).map((ev, index) => ({
    ...ev,
    key: `${ev.eventType}:${ev.subject ?? ""}:${index}`,
  }));
  const multipleEvents = events.length > 1;
  const timeLabel = formatDateRelative(message.createdAt);
  return (
    <article
      ref={articleRef}
      data-routine-wake="true"
      aria-label={`Routine run: ${routineName}`}
      class={classes.routineBubble}
    >
      <header class={classes.routineBubbleHeader}>
        <span aria-hidden="true" class={classes.routineBubbleIcon}>
          <Icon name="routine" aria-hidden="true" />
        </span>
        <span title={routineName} class={classes.routineBubbleName}>
          {routineName}
        </span>
        <time {...{ datetime: message.createdAt }} class={classes.routineBubbleTime}>
          {timeLabel}
        </time>
      </header>
      {If(multipleEvents, () => (
        <ul aria-label="Events in this run" class={classes.routineBubbleEvents}>
          {For(
            events,
            (ev) => (
              <li class={classes.routineBubbleEventItem}>
                <span class={classes.routineBubbleEventText}>{eventLineLabel(ev)}</span>
                <time {...{ datetime: ev.occurredAt }} class={classes.routineBubbleEventTime}>
                  {formatDateRelative(ev.occurredAt)}
                </time>
              </li>
            ),
            { key: "key" },
          )}
        </ul>
      ))}
      {If(instruction.length > 0, () => (
        <div class={classes.routineBubbleBody}>
          <Collapsible>
            <p class={classes.routineBubbleInstruction}>{instruction}</p>
          </Collapsible>
        </div>
      ))}
    </article>
  );
}

interface RoutineWakeBubbleProps {
  turn: Cell<Turn>;
}

/**
 * Renders the opening bubble for a routine run (`source = 'trigger'`) on the left,
 * in the distinct routine colour.
 */
export function RoutineWakeBubble(props: RoutineWakeBubbleProps) {
  const { turn } = props;
  const wakes = Cell.derived(() => turn.get().users.filter((message) => message.routineWake));
  return For(wakes, (message) => <RoutineWakeItem message={message} />, { key: "id" });
}
