import { Cell, If } from "retend";
import { Icon } from "squire-ui";

import { useChat } from "@/scopes/ChatScope";

import { CopyButton } from "./CopyButton";
import { MessageTime } from "./MessageTime";
import type { ReplyPane } from "./replyState";

import classes from "./Chat.module.css";

interface ReplyActionsProps {
  pane: ReplyPane;
}

/** Copy and branch controls for a completed reply, then when it was written. */
export function ReplyActions(props: ReplyActionsProps) {
  const { pane } = props;
  const { branch, busy, snapshot } = useChat();
  const branchDisabled = Cell.derived(() => {
    return busy.get() || snapshot.get()?.conversation.executionStatus === "running";
  });
  // An agent chat branches only from its latest reply: the agent copies its
  // whole session, not the session up to an earlier message.
  const canBranch = Cell.derived(() => {
    const current = snapshot.get();
    if (current?.conversation.acpContinuable === undefined) return true;
    return pane.messageId !== null && current.messages.at(-1)?.id === pane.messageId;
  });

  const copyText = () => {
    return pane.text;
  };
  const branchHere = async () => {
    if (pane.messageId !== null) {
      await branch(pane.messageId);
    }
  };

  return (
    <>
      <CopyButton text={copyText} label="Copy reply" />
      {If(canBranch, () => (
        <button
          type="button"
          disabled={branchDisabled}
          title="Branch into a new chat from this reply"
          aria-label="Branch into a new chat from this reply"
          class={classes.actionButton}
          onClick={branchHere}
        >
          <Icon name="branch" aria-hidden="true" />
        </button>
      ))}
      {If(pane.createdAt, (at) => (
        <MessageTime at={at} />
      ))}
    </>
  );
}
