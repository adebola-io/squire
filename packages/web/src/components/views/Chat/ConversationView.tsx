import { Cell, If } from "retend";

import { LoadingState } from "@/components/ui/LoadingState";
import { useChat } from "@/scopes/ChatScope";

import { ConversationOffline } from "./ConversationOffline";
import { Transcript, type TranscriptProps } from "./Transcript";

import classes from "./Chat.module.css";

/**
 * Show delayed initial loading feedback or a retryable load error in place of the conversation.
 */
function ConversationLoading() {
  const { conversationError, retryConversation } = useChat();
  const loadError = Cell.derived(() => {
    const message = conversationError.get();
    return message === null ? null : `Couldn't load this chat: ${message}`;
  });
  return (
    <section class={classes.conversationContent}>
      <LoadingState
        screen
        label="Opening conversation…"
        error={loadError}
        onRetry={retryConversation}
      />
    </section>
  );
}

/**
 * Render the prepared snapshot without additional async work. Preserve the current view while
 * switching chats, and make it inert until replacement data is ready. A conversation on a
 * computer that cannot be reached says so, with what the index still knows about it.
 */
export function ConversationView(props: TranscriptProps = {}) {
  const { runBoundaries, empty, footer } = props;
  const { snapshot, switching, conversationError, unreachable } = useChat();
  // Replace the previous conversation with an error if the selected chat fails to load.
  const showContent = Cell.derived(() => {
    return snapshot.get() !== null && !(switching.get() && conversationError.get() !== null);
  });
  return If(unreachable, {
    true: () => <ConversationOffline />,
    false: () =>
      If(showContent, {
        true: () => (
          <section
            data-pending={switching}
            inert={switching}
            aria-busy={switching}
            class={classes.conversationContent}
          >
            <Transcript runBoundaries={runBoundaries} empty={empty} footer={footer} />
          </section>
        ),
        false: () => <ConversationLoading />,
      }),
  });
}
