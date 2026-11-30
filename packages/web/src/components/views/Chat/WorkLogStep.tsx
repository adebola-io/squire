import { Cell } from "retend";

import { LOCAL_DEVICE } from "@/platform/deviceScope";
import { useChat } from "@/scopes/ChatScope";

import { ChatToolIcon } from "./ChatToolIcon";
import { EarlierSteps } from "./EarlierSteps";
import { Markdown } from "./Markdown";
import { ToolCallStep } from "./WorkLogParts";
import { ReasoningStep } from "./WorkLogReasoning";
import type { LogEntry } from "./workLogState";

import classes from "./WorkLog.module.css";

interface LogStepItemProps {
  entry: Cell<LogEntry>;
  loadingEarlier: Cell<boolean>;
  onShowEarlier: () => void;
}

/** Keep execution rows mounted and open details in the side panel. */
export function LogStepItem(props: LogStepItemProps) {
  const { entry, loadingEarlier, onShowEarlier } = props;
  const { selected } = useChat();
  const device = selected.peek()?.device ?? LOCAL_DEVICE;
  const current = entry.get();

  switch (current.kind) {
    case "tool": {
      const call = Cell.derived(() => {
        const latest = entry.get();
        return latest.kind === "tool" ? latest.call : current.call;
      });
      return <ToolCallStep call={call} />;
    }
    case "reasoning":
      return <ReasoningStep entry={entry} />;
    case "earlier":
      return <EarlierSteps count={current.count} loading={loadingEarlier} onShow={onShowEarlier} />;
    case "message":
      return (
        <li data-kind="message" class={classes.step}>
          <span aria-hidden="true" class={classes.marker}>
            <span class={classes.milestone} />
          </span>
          <div class={classes.stepMessage}>
            <div class={classes.stepMarkdown}>
              <Markdown text={current.text} device={device} />
            </div>
          </div>
        </li>
      );
    case "done":
      return (
        <li data-kind="done" class={classes.step}>
          <span class={classes.marker}>
            <ChatToolIcon name="checkmark" />
          </span>
          <div class={classes.body}>
            <p class={classes.stepTitle}>Done</p>
          </div>
        </li>
      );
  }
}
