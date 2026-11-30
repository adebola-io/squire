import { Menu } from "innate-ui";
import { Cell } from "retend";
import { Icon, type IconName } from "squire-ui";

import {
  OptionsMenuContent,
  OptionsMenuItem,
  OptionsMenuSeparator,
} from "@/components/ui/OptionsMenu";
import { pinConversation, renameConversation } from "@/platform/desktopClient";
import type { DesktopConversation } from "@/platform/desktopEvents";
import { useChat } from "@/scopes/ChatScope";
import type { ConversationRow } from "@/scopes/conversationSync";
import { useAutoFocus } from "@/utils/hooks";
import { renameFieldKeyDown, selectFieldText } from "@/utils/renameField";

import classes from "./Chat.module.css";

export function useSearchRowActions(
  live: Cell<ConversationRow>,
  onUpdated: (key: string, updated: DesktopConversation) => void,
  onDeleted: (key: string) => void,
) {
  const { conversationUpdated, requestDeleteConversation } = useChat();
  const menuOpen = Cell.source(false);
  const renaming = Cell.source(false);
  const titleDraft = Cell.source(live.peek().conversation.title);

  const renameTask = Cell.task(async (nextTitle: string) => {
    const current = live.peek();
    const updated = await renameConversation(current.device, current.conversation.id, nextTitle);
    conversationUpdated({ device: current.device, id: current.conversation.id }, updated);
    onUpdated(current.key, updated);
    renaming.set(false);
  });

  const pinTask = Cell.task(async () => {
    const current = live.peek();
    const updated = await pinConversation(
      current.device,
      current.conversation.id,
      current.conversation.pinnedAt === null,
    );
    conversationUpdated({ device: current.device, id: current.conversation.id }, updated);
    onUpdated(current.key, updated);
  });

  const isPinned = Cell.derived(() => live.get().conversation.pinnedAt !== null);
  const error = Cell.derived(() => renameTask.error.get() ?? pinTask.error.get());

  const startRename = () => {
    Cell.batch(() => {
      menuOpen.set(false);
      titleDraft.set(live.peek().conversation.title);
      renaming.set(true);
    });
  };
  const cancelRename = () => renaming.set(false);
  const saveTitle = () => {
    if (!renaming.peek() || renameTask.pending.peek()) return;
    const next = titleDraft.peek().trim();
    if (next === "" || next === live.peek().conversation.title) {
      renaming.set(false);
      return;
    }
    void renameTask.runWith(next);
  };
  const togglePin = () => {
    if (pinTask.pending.peek()) return;
    menuOpen.set(false);
    void pinTask.runWith(null);
  };
  const deleteChat = () => {
    menuOpen.set(false);
    const current = live.peek();
    requestDeleteConversation({
      ref: { device: current.device, id: current.conversation.id },
      title: current.conversation.title || "New Chat",
      onDeleted: () => onDeleted(current.key),
    });
  };

  return {
    menuOpen,
    renaming,
    titleDraft,
    renamePending: renameTask.pending,
    pinPending: pinTask.pending,
    isPinned,
    error,
    startRename,
    cancelRename,
    saveTitle,
    togglePin,
    deleteChat,
  };
}

export type SearchRowActionState = ReturnType<typeof useSearchRowActions>;

interface SearchRowRenameProps {
  draft: Cell<string>;
  excerpt: Cell<string>;
  pending: Cell<boolean>;
  onDraftChange: (value: string) => void;
  onSave: () => void;
  onCancel: () => void;
}

export function SearchRowRename(props: SearchRowRenameProps) {
  const { draft, excerpt, pending, onDraftChange, onSave, onCancel } = props;
  const inputRef = Cell.source<HTMLInputElement | null>(null);
  const onKeyDown = renameFieldKeyDown({ onCommit: onSave, onCancel });
  useAutoFocus(inputRef, { defer: "frame", selection: "all" });

  return (
    <form aria-busy={pending} class={classes.searchRowRename} onSubmit--prevent={onSave}>
      <span class={classes.searchRowTitle}>
        <input
          ref={inputRef}
          value={draft}
          aria-label="Chat title"
          disabled={pending}
          class={classes.historyTitleInput}
          onInput={(event) => onDraftChange((event.currentTarget as HTMLInputElement).value)}
          onFocus={selectFieldText}
          onKeyDown={onKeyDown}
          onBlur={onSave}
        />
      </span>
      <span title={excerpt} class={classes.searchRowPreview}>
        {excerpt}
      </span>
    </form>
  );
}

interface SearchRowActionsProps {
  title: Cell<string>;
  actions: SearchRowActionState;
}

export function SearchRowActions(props: SearchRowActionsProps) {
  const { title, actions } = props;
  const pinIcon = Cell.derived<IconName>(() => (actions.isPinned.get() ? "pinOff" : "pin"));
  const pinLabel = Cell.derived(() => (actions.isPinned.get() ? "Unpin" : "Pin"));
  const label = Cell.derived(() => `Actions for ${title.get()}`);
  const stopRowOpen = (event: MouseEvent) => event.stopPropagation();

  return (
    <Menu align="end" open={actions.menuOpen} onOpenChange={(next) => actions.menuOpen.set(next)}>
      <Menu.Trigger>
        <button
          type="button"
          title={label}
          aria-label={label}
          class={classes.searchRowMenuBtn}
          onClick={stopRowOpen}
        >
          <Icon name="threeDots" aria-hidden="true" />
        </button>
      </Menu.Trigger>
      <OptionsMenuContent aria-label={label}>
        <OptionsMenuItem disabled={actions.pinPending} onClick={actions.togglePin}>
          <Menu.Item.Start>
            <Icon name={pinIcon} aria-hidden="true" />
          </Menu.Item.Start>
          {pinLabel}
        </OptionsMenuItem>
        <OptionsMenuItem onClick={actions.startRename}>
          <Menu.Item.Start>
            <Icon name="edit" aria-hidden="true" />
          </Menu.Item.Start>
          Rename
        </OptionsMenuItem>
        <OptionsMenuSeparator />
        <OptionsMenuItem tone="danger" onClick={actions.deleteChat}>
          <Menu.Item.Start>
            <Icon name="trash" aria-hidden="true" />
          </Menu.Item.Start>
          Delete chat
        </OptionsMenuItem>
      </OptionsMenuContent>
    </Menu>
  );
}
