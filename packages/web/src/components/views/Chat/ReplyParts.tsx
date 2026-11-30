import { Cell, If } from "retend";
import { Icon } from "squire-ui";

import { LOCAL_DEVICE } from "@/platform/deviceScope";
import { useChat } from "@/scopes/ChatScope";

import { Markdown } from "./Markdown";
import type { Phase, ReplyPane, ReplyState } from "./replyState";
import { WorkingElapsed } from "./WorkingElapsed";

import classes from "./Chat.module.css";

interface ReplyPartProps {
  pane: ReplyPane;
  reply: ReplyState;
}

interface ReplyHeaderProps {
  phase: Cell<Phase>;
  reply: ReplyState;
  hasWork: Cell<boolean>;
  open: Cell<boolean>;
  onToggle: () => void;
}

/** Stable work status; reasoning and individual actions belong in the Work Log. */
export function ReplyHeader(props: ReplyHeaderProps) {
  const { phase, reply, hasWork, open, onToggle } = props;
  const working = Cell.derived(() => phase.get() === "working");
  const expanded = Cell.derived(() => String(hasWork.get() && open.get()));
  const disabled = Cell.derived(() => !hasWork.get());
  const toggleTitle = Cell.derived(() => (hasWork.get() ? "Show or hide execution history" : ""));
  const label = Cell.derived(() => {
    switch (phase.get()) {
      case "working":
        return "Working";
      case "done":
      case "continued":
        return reply.workedFor.get();
      case "error":
        return "Ended with an error";
      case "unanswered":
        return "Ended without an answer";
      default:
        return "Stopped";
    }
  });
  return (
    <div data-phase={phase} class={classes.replyHeader}>
      <button
        type="button"
        disabled={disabled}
        aria-expanded={expanded}
        aria-label="Toggle execution history"
        title={toggleTitle}
        class={classes.workToggle}
        onClick={onToggle}
      >
        <span role="status" aria-live="polite" class={classes.workStatus}>
          {label}
        </span>
        {If(working, () => (
          <WorkingElapsed startedAt={reply.startedAt} />
        ))}
        {If(hasWork, () => (
          <span aria-hidden="true" class={classes.workToggleMarker}>
            <Icon name="caret" class={classes.workToggleCaret} />
          </span>
        ))}
      </button>
    </div>
  );
}

export function ReplyBody(props: ReplyPartProps) {
  const { pane, reply } = props;
  const { selected } = useChat();
  const device = selected.peek()?.device ?? LOCAL_DEVICE;
  switch (pane.phase) {
    case "done":
      return <Markdown text={pane.text} interactive device={device} />;
    case "error":
      return If(reply.showsErrorText, () => (
        <p role="alert" class={classes.replyError}>
          {reply.errorText}
        </p>
      ));
    default:
      return [];
  }
}
