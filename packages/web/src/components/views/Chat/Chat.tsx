import { useChat } from "@/scopes/ChatScope";

import { SnapOverlay } from "./SnapOverlay";
import { SplitChatStage } from "./SplitChatStage";

import classes from "./Chat.module.css";

/**
 * Root chat workspace: the conversation stage, whose primary pane holds New Chat or the open
 * chat and stays mounted across chats and splits, plus the translucent drag-to-snap overlay.
 */
export function Chat() {
  const { drag } = useChat();

  return (
    <div ref={drag.workspaceRef} class={classes.chatWorkspace}>
      <SplitChatStage />
      <SnapOverlay target={drag.snapTarget} />
    </div>
  );
}
