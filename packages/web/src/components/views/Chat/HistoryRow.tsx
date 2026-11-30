import { Tooltip } from "innate-ui";
import { Cell, createUnique, If, onConnected } from "retend";
import { Icon } from "squire-ui";

import { AppLink } from "@/components/ui/AppLink";
import { ErrorToast } from "@/components/ui/ErrorToast";
import type { BrowserPresence } from "@/platform/browserViewer";
import { pinConversation, renameConversation } from "@/platform/desktopClient";
import { LOCAL_DEVICE, type DeviceId } from "@/platform/deviceScope";
import { chatPath, useChat } from "@/scopes/ChatScope";
import type { ConversationRow } from "@/scopes/conversationSync";
import { useDevices } from "@/scopes/DevicesScope";
import { useAutoFocus } from "@/utils/hooks";
import { renameFieldKeyDown, selectFieldText } from "@/utils/renameField";

import type { ChatDragController } from "./chatDrag";
import { plainPreview } from "./chatModel";
import { HistoryRowMenu } from "./HistoryRowMenu";

import classes from "./Chat.module.css";

interface HistoryRowProps {
  /** Initial row data used as a fallback. */
  initial: ConversationRow;
  /** Current conversation list, including live updates. */
  conversations: Cell<ConversationRow[]>;
  /** Every computer's open browser conversations, as far as they are known here. */
  presence: Cell<Map<DeviceId, BrowserPresence>>;
  /** The open conversation's computer; its rows show the browser mark too. */
  /** Computers the index reports offline. */
  offlineDevices: Cell<Set<DeviceId>>;
  /** Optional drag-to-pin controller from the sidebar. */
  drag?: ChatDragController;
}

function useHistoryRow(row: Cell<ConversationRow>, offlineDevices: Cell<Set<DeviceId>>) {
  const titleDraft = Cell.source(row.get().conversation.title);
  const renaming = Cell.source(false);
  const rowRef = Cell.source<HTMLElement | null>(null);
  // Restore focus to the row after renaming.
  let returnFocus = false;
  const rename = Cell.task(async () => {
    const current = row.get();
    await renameConversation(current.device, current.conversation.id, titleDraft.get().trim());
    returnFocus = true;
    renaming.set(false);
  });
  const { routeSelectedKey, conversationUpdated, requestDeleteConversation } = useChat();
  const togglePin = Cell.task(async () => {
    const current = row.get();
    const updated = await pinConversation(
      current.device,
      current.conversation.id,
      current.conversation.pinnedAt === null,
    );
    conversationUpdated({ device: current.device, id: current.conversation.id }, updated);
  });
  const isPinned = Cell.derived(() => row.get().conversation.pinnedAt !== null);
  // The routed chat, not the primary pane's: inside a split the split's own row is selected.
  const isSelected = Cell.derived(() => routeSelectedKey.get() === row.get().key);
  const title = Cell.derived(() => row.get().conversation.title || "New Chat");
  const preview = Cell.derived(() => plainPreview(row.get().conversation.preview ?? ""));
  const offline = Cell.derived(() => {
    const device = row.get().device;
    return device !== LOCAL_DEVICE && offlineDevices.get().has(device);
  });
  // An offline computer's row never claims to be working: its status cannot be known.
  const isRunning = Cell.derived(
    () => !offline.get() && row.get().conversation.executionStatus === "running",
  );
  // Rows from paired computers arrive unparsed, so absent routine fields are `undefined`, not null.
  const isRoutine = Cell.derived(() => {
    const conv = row.get().conversation;
    return Boolean(conv.routineId) || conv.routineDeleted === true;
  });
  // A run cut off by Squire stopping failed as surely as one that errored: the chat shows both as
  // "Ended with an error".
  const isError = Cell.derived(() => {
    if (offline.get() || isRunning.get()) return false;
    const status = row.get().conversation.executionStatus;
    return status === "error" || status === "interrupted";
  });
  // Use a spinner while running, an error indicator on failure, and an unread dot on completion.
  const showUnread = Cell.derived(
    () => !isRunning.get() && !isError.get() && row.get().conversation.unread,
  );
  const routineLabel = Cell.derived(() => {
    const conv = row.get().conversation;
    if (conv.routineDeleted === true) return "Routine deleted";
    if (conv.routineName) return conv.routineName;
    return conv.routineId ? "Routine" : undefined;
  });
  const rowTooltip = Cell.derived(() => {
    const routine = routineLabel.get();
    return routine ? `${title.get()} · ${routine}` : title.get();
  });
  const rowAriaLabel = Cell.derived(() => {
    const routine = routineLabel.get();
    return routine ? `${title.get()}, routine: ${routine}` : undefined;
  });
  const actionsTitle = Cell.derived(() => `Actions for ${title.get()}`);
  const ariaCurrent = Cell.derived(() => (isSelected.get() ? "page" : undefined));

  const startRename = () => {
    Cell.batch(() => {
      titleDraft.set(row.get().conversation.title);
      renaming.set(true);
    });
  };
  const cancelRename = () => {
    returnFocus = true;
    renaming.set(false);
  };
  // Save on Enter or blur. Exit unchanged for an empty or unmodified title.
  const saveTitle = () => {
    if (!renaming.get() || rename.pending.get()) return;
    const next = titleDraft.get().trim();
    if (next === "" || next === row.get().conversation.title) {
      cancelRename();
      return;
    }
    void rename.runWith(null);
  };
  const toggleChatPin = () => {
    if (!togglePin.pending.get()) {
      void togglePin.runWith(null);
    }
  };
  const deleteChat = () => {
    const current = row.get();
    requestDeleteConversation({
      ref: { device: current.device, id: current.conversation.id },
      title: title.get(),
    });
  };

  onConnected(rowRef, (element) => {
    if (returnFocus) {
      returnFocus = false;
      element.focus();
    }
  });

  return {
    rowRef,
    titleDraft,
    renaming,
    rename,
    togglePin,
    isPinned,
    ariaCurrent,
    isSelected,
    title,
    preview,
    isRunning,
    isError,
    showUnread,
    isRoutine,
    routineLabel,
    rowTooltip,
    rowAriaLabel,
    offline,
    actionsTitle,
    toggleChatPin,
    startRename,
    cancelRename,
    saveTitle,
    deleteChat,
  };
}

interface RemoteTooltipProps {
  device: DeviceId;
  rowKey: string;
}

/** Explain the remote computer with the same popover as the browser indicator. */
function RemoteTooltip(props: RemoteTooltipProps) {
  const { device, rowKey } = props;
  const { choices } = useDevices();
  const name = Cell.derived(
    () => choices.get().find((choice) => choice.id === device)?.name ?? "another computer",
  );
  const label = Cell.derived(() => `Chat on ${name.get()}`);
  return If(device !== LOCAL_DEVICE, () => (
    <Tooltip id={`history-remote-${rowKey}`} side="right">
      <Tooltip.Trigger>
        <span role="img" aria-label={label} class={classes.historyRemote}>
          <Icon name="cloud" aria-hidden="true" />
        </span>
      </Tooltip.Trigger>
      <Tooltip.Content class={classes.historyRemoteTooltip}>
        This chat lives on {name}.
      </Tooltip.Content>
    </Tooltip>
  ));
}

/**
 * Chat history row with inline title editing, on whichever computer it lives. Unique per
 * conversation so a row keeps its rename draft, focus, and in-flight state when it moves to
 * another date section.
 */
export const HistoryRow = createUnique<HistoryRowProps>((props) => {
  // The lists arrive as cells of their own, so reading the props once keeps every value live.
  const { initial, conversations, presence, offlineDevices, drag } = props.get();
  const row = Cell.derived(() => {
    const current = conversations.get().find((item) => {
      return item.key === initial.key;
    });
    return current ?? initial;
  });
  const state = useHistoryRow(row, offlineDevices);
  const {
    renaming,
    isSelected,
    title,
    preview,
    isRunning,
    isError,
    showUnread,
    isRoutine,
    routineLabel,
    rowTooltip,
    rowAriaLabel,
    offline,
  } = state;
  const isDragging = Cell.derived(() => drag?.hiddenKey.get() === row.get().key);
  // What each computer last reported, kept after the person looks elsewhere: a browser that is
  // still open must not lose its badge because a chat on another computer is in front.
  const hasBrowser = Cell.derived(() => {
    const known = presence.get().get(row.get().device);
    return known?.conversations.includes(row.get().conversation.id) ?? false;
  });
  const href = chatPath({ device: initial.device, id: initial.conversation.id });
  const handlePointerDown = (event: PointerEvent) => {
    drag?.onRowPointerDown(row.get(), isSelected.get(), event);
  };

  return (
    <div
      data-renaming={renaming}
      data-offline={offline}
      data-dragging={isDragging}
      class={classes.historyItem}
    >
      {/* Watching up here, because the row swaps this for the title editor while renaming. */}
      <ErrorToast error={state.rename.error} />
      {If(renaming, {
        true: () => {
          return (
            <TitleField
              draft={state.titleDraft}
              preview={preview}
              pending={state.rename.pending}
              onDraftChange={(value) => state.titleDraft.set(value)}
              onSave={state.saveTitle}
              onCancel={state.cancelRename}
            />
          );
        },
        false: () => {
          return (
            <HistoryRowMenu
              title={state.actionsTitle}
              pinned={state.isPinned}
              pinPending={state.togglePin.pending}
              error={state.togglePin.error}
              triggerRef={state.rowRef}
              onTogglePin={state.toggleChatPin}
              onRename={state.startRename}
              onDelete={state.deleteChat}
            >
              <AppLink
                ref={state.rowRef}
                href={href}
                data-selected={isSelected}
                data-error={isError}
                aria-current={state.ariaCurrent}
                aria-label={rowAriaLabel}
                title={rowTooltip}
                draggable="false"
                class={classes.historyButton}
                onDragStart={(event) => event.preventDefault()}
                onPointerDown={handlePointerDown}
              >
                <span title={rowTooltip} class={classes.historyTitle}>
                  {If(isRoutine, () => (
                    <span
                      title={routineLabel}
                      aria-hidden="true"
                      class={classes.historyRoutineIcon}
                    >
                      <Icon name="routine" aria-hidden="true" />
                    </span>
                  ))}
                  <span class={classes.historyTitleText}>{title}</span>
                  <span class={classes.historyIndicators}>
                    {If(isRunning, () => (
                      <span title="Working" class={classes.historyStatus}>
                        <Icon name="spinner" aria-hidden="true" class={classes.historySpinner} />
                        <span class={classes.srOnly}>Working</span>
                      </span>
                    ))}
                    {If(isError, () => (
                      <span title="Last run failed" class={classes.historyErrorMark}>
                        <Icon name="alert" aria-hidden="true" />
                        <span class={classes.srOnly}>Failed</span>
                      </span>
                    ))}
                    {If(showUnread, () => (
                      <span title="Unread" class={classes.unreadMark}>
                        <span class={classes.srOnly}>Unread</span>
                      </span>
                    ))}
                    <RemoteTooltip device={initial.device} rowKey={initial.key} />
                    {If(hasBrowser, () => (
                      <Tooltip id={`history-browser-${initial.key}`} side="right">
                        <Tooltip.Trigger>
                          <span class={classes.historyBrowser}>
                            <Icon name="browser" aria-hidden="true" />
                            <span class={classes.srOnly}>Browser open in this chat</span>
                          </span>
                        </Tooltip.Trigger>
                        <Tooltip.Content>Squire has a browser open in this chat</Tooltip.Content>
                      </Tooltip>
                    ))}
                  </span>
                </span>
                <span title={preview} class={classes.historyPreview}>
                  {preview}
                </span>
              </AppLink>
            </HistoryRowMenu>
          );
        },
      })}
    </div>
  );
});

interface TitleFieldProps {
  draft: Cell<string>;
  preview: Cell<string>;
  pending: Cell<boolean>;
  onDraftChange: (value: string) => void;
  onSave: () => void;
  onCancel: () => void;
}

/** Title editor sized to match the history row. */
function TitleField(props: TitleFieldProps) {
  const { draft, preview, pending, onDraftChange, onSave, onCancel } = props;
  const inputRef = Cell.source<HTMLInputElement | null>(null);

  // Enter saves and blurs; Escape cancels and blurs. Keep submit and blur as save fallbacks.
  const onKeyDown = renameFieldKeyDown({ onCommit: onSave, onCancel });

  // Focus on the next animation frame, after the closing menu restores focus to its trigger.
  useAutoFocus(inputRef, { defer: "frame", selection: "all" });

  return (
    <form
      aria-busy={pending}
      class={[classes.historyButton, classes.historyRename]}
      onSubmit--prevent={onSave}
    >
      <span class={classes.historyTitle}>
        <input
          ref={inputRef}
          value={draft}
          aria-label="Chat title"
          disabled={pending}
          class={classes.historyTitleInput}
          onInput={(event) => {
            onDraftChange((event.currentTarget as HTMLInputElement).value);
          }}
          onFocus={selectFieldText}
          onKeyDown={onKeyDown}
          onBlur={onSave}
        />
      </span>
      <span title={preview} class={classes.historyPreview}>
        {preview}
      </span>
    </form>
  );
}
