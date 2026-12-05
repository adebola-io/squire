import { Await, Cell, If, Switch } from "retend";
import { EmptyScreen } from "squire-ui";

import { AppLink } from "@/components/ui/AppLink";
import { LoadingState } from "@/components/ui/LoadingState";
import { SidePanel } from "@/components/ui/RightPanel/RightPanel";
import {
  VirtualKeyboardAwareView,
  VirtualKeyboardTriggers,
} from "@/components/ui/VirtualKeyboardAwareView";
import { DesktopRequestError } from "@/platform/desktopClient";
import { useChat } from "@/scopes/ChatScope";
import { useLayout } from "@/scopes/LayoutScope";

import { ChatHome } from "./ChatHome";
import { ChatPaneHeader } from "./ChatPaneHeader";
import { useWorkStepPanel } from "./ChatStepPanel";
import { Composer } from "./Composer";
import { ConversationView } from "./ConversationView";

import classes from "./Chat.module.css";

interface KeyboardVisibilityDetail {
  approximateHeight: number;
}

interface ChatPaneProps {
  /** True in a split: the header adds the pane's focus and close button, and the pane scopes its
   * inspector to itself. A single chat uses the window-level inspector. */
  showHeader: Cell<boolean>;
  /** True for the leftmost pane, which the sidebar's floating toggle sits over. */
  first: Cell<boolean>;
  /** Flex share CSS variable in split mode. */
  flexGrow?: Cell<string>;
  /** Derived pane inline width in pixels for deciding side-panel vs bottom-sheet presentation. */
  paneWidth?: Cell<number>;
  /** Temporary min-inline-size on the inner content column while a split pane animates open. */
  mainMinWidth?: Cell<string | undefined>;
  /** Called when this pane mounts or unmounts for layout resize animations. */
  onPaneElement?: (element: HTMLElement | null) => void;
  /** Called when the user interacts with or focuses this pane. */
  onActivate?: () => void;
  /** Called when the user clicks the split header close button to remove only this pane. */
  onRemoveFromSplit: () => void;
}

function useChatPaneState(props: ChatPaneProps) {
  const { first, showHeader, onPaneElement } = props;
  const { sidebarIsOpen, isNarrow } = useLayout();
  const {
    providers,
    selected,
    snapshot,
    summary,
    conversationError,
    unreachable,
    refreshProviders,
    paneFocused,
    paneDragEvents,
  } = useChat();
  const paneRef = Cell.source<HTMLElement | null>(null);
  const keyboardHeight = Cell.source(0);
  const inspector = useWorkStepPanel();

  const providersError = Cell.derived(() => providers.error.get()?.message ?? null);
  const composerTranslate = Cell.derived(() => {
    const height = keyboardHeight.get();
    return height > 0 ? `0px calc(-${height}px + var(--squire-space-3))` : "0px 0px";
  });
  const keyboardVisible = Cell.derived(() => keyboardHeight.get() > 0);
  // The title of the conversation on screen: while the next chat loads, the transcript keeps the
  // previous one, so the header does too and both change together.
  const paneTitle = Cell.derived(
    () => snapshot.get()?.conversation.title || summary.get()?.conversation.title || "New Chat",
  );
  // Narrow layouts place the toggle themselves (see `.splitStage[data-mobile]`).
  const clearToggle = Cell.derived(() => first.get() && !sidebarIsOpen.get() && !isNarrow.get());
  // Check provider readiness once. Route changes must not suspend the chat view. A failed read
  // reads as null, and it is not an empty list: a computer that cannot be reached has not said it
  // has no providers, so its conversation opens and shows it offline, and any other failure
  // offers a retry.
  const setup = Cell.derivedAsync(async (get): Promise<"ready" | "none" | "failed"> => {
    const read = await get(providers);
    if (read !== null) return read.profiles.length > 0 ? "ready" : "none";
    const error = providers.error.peek();
    return error instanceof DesktopRequestError && error.unreachable ? "ready" : "failed";
  });

  // Keep the home screen visible until the first conversation loads, fails, or shows an
  // optimistic first message. Direct chat links use the normal loading state.
  let shown: "home" | "conversation" =
    selected.get() === null && snapshot.get() === null ? "home" : "conversation";
  const mode = Cell.derived(() => {
    const ready = snapshot.get() !== null || conversationError.get() !== null || unreachable.get();
    if (selected.get() === null && snapshot.get() === null) {
      shown = "home";
    } else if (ready || shown === "conversation") {
      shown = "conversation";
    }
    return shown;
  });

  // A new chat has no conversation to title. In a split it keeps the header for its close button.
  const hasHeader = Cell.derived(() => mode.get() === "conversation" || showHeader.get());

  const handleKeyboardChange = ({ approximateHeight }: KeyboardVisibilityDetail) => {
    keyboardHeight.set(approximateHeight);
  };

  paneRef.listen((node) => onPaneElement?.(node));

  return {
    paneRef,
    paneFocused,
    paneDragEvents,
    paneTitle,
    hasHeader,
    clearToggle,
    providersError,
    refreshProviders,
    setup,
    mode,
    keyboardVisible,
    composerTranslate,
    handleKeyboardChange,
    inspector,
  };
}

/** The active computer has no providers; its own Settings page adds them. */
function ChatSetup() {
  const { activeDevice } = useChat();
  const href = Cell.derived(() => `/settings/providers?device=${activeDevice.get()}`);
  return (
    <section class={classes.home}>
      <EmptyScreen icon="extension" text="Add a provider in Settings to start chatting." />
      {If(href, (path) => (
        <AppLink href={path} class={classes.setupLink}>
          Set up a provider
        </AppLink>
      ))}
    </section>
  );
}

/**
 * One independent chat pane. Keep one composer mounted beneath the changing home introduction or
 * conversation transcript, and preserve the previous transcript (inert) while the next chat loads.
 * Execution steps open in the window's side panel for a single chat; in a split they open inside
 * the pane (docked on the right when it is >= 58rem wide, a pane-scoped bottom sheet otherwise).
 */
export function ChatPane(props: ChatPaneProps) {
  const { showHeader, flexGrow, paneWidth, mainMinWidth, onActivate, onRemoveFromSplit } = props;
  const state = useChatPaneState(props);
  const paneStyle = flexGrow !== undefined ? { "--pane-flex": flexGrow } : undefined;
  const mainStyle = mainMinWidth !== undefined ? { minInlineSize: mainMinWidth } : undefined;

  return (
    <div
      ref={state.paneRef}
      data-chat-pane
      data-split-pane={showHeader}
      data-focused={state.paneFocused}
      class={classes.chatPane}
      onPointerDown={onActivate}
      onFocusIn={onActivate}
      onDragEnter={state.paneDragEvents.onDragEnter}
      onDragOver={state.paneDragEvents.onDragOver}
      onDragLeave={state.paneDragEvents.onDragLeave}
      onDrop={state.paneDragEvents.onDrop}
      style={paneStyle}
    >
      <div data-chat-pane-main class={classes.chatPaneMain} style={mainStyle}>
        {If(state.hasHeader, () => (
          <ChatPaneHeader
            title={state.paneTitle}
            split={showHeader}
            focused={state.paneFocused}
            clearToggle={state.clearToggle}
            onRemoveFromSplit={onRemoveFromSplit}
          />
        ))}
        <Await
          fallback={
            <LoadingState
              screen
              label="Opening chat…"
              error={state.providersError}
              onRetry={state.refreshProviders}
            />
          }
        >
          {Switch(state.setup, {
            ready: () => (
              <section data-mode={state.mode} class={classes.chatView}>
                {Switch(state.mode, {
                  home: () => <ChatHome />,
                  conversation: () => <ConversationView />,
                })}
                <VirtualKeyboardAwareView
                  data-keyboard-visible={state.keyboardVisible}
                  class={classes.column}
                  onKeyboardVisibilityChange={state.handleKeyboardChange}
                  style={{ translate: state.composerTranslate }}
                >
                  {() => (
                    <VirtualKeyboardTriggers>
                      <Composer />
                    </VirtualKeyboardTriggers>
                  )}
                </VirtualKeyboardAwareView>
              </section>
            ),
            none: () => <ChatSetup />,
            failed: () => (
              <LoadingState
                screen
                label="Opening chat…"
                error={state.providersError}
                onRetry={state.refreshProviders}
              />
            ),
          })}
        </Await>
      </div>
      <SidePanel
        content={state.inspector.content}
        containerWidth={paneWidth}
        scoped={showHeader}
        active={state.paneFocused}
        onClose={state.inspector.close}
      />
    </div>
  );
}
