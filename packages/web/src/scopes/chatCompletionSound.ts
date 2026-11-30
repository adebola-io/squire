import { onSetup, type Cell } from "retend";

import { useNotificationChime } from "@/platform/notificationSound";
import type { ConversationRow } from "@/scopes/conversationSync";

/**
 * Play a subtle notification chime whenever a running conversation finishes cleanly while Squire
 * is not focused. Observes `conversations` directly so local and remote runs share one source of
 * truth, one completion rule, and one stable deduplication key.
 */
export function useChatCompletionSound(conversations: Cell<ConversationRow[]>): void {
  const chime = useNotificationChime();
  const running = new Set<string>();

  const seed = (rows: ConversationRow[]) => {
    running.clear();
    for (const row of rows) {
      if (row.conversation.executionStatus === "running") {
        running.add(row.key);
      }
    }
  };

  conversations.listen((rows) => {
    const nextRunning = new Set<string>();
    for (const row of rows) {
      const { executionStatus, executionError, executionStartedAt, updatedAt } = row.conversation;
      if (executionStatus === "running") {
        nextRunning.add(row.key);
      } else if (running.has(row.key) && executionStatus === "idle" && executionError === null) {
        const runStamp = executionStartedAt ?? updatedAt;
        void chime.notify(`${row.key}|${runStamp}`);
      }
    }
    running.clear();
    for (const key of nextRunning) {
      running.add(key);
    }
  });

  onSetup(() => {
    seed(conversations.peek());
  });
}
