import { Cell, If, onConnected } from "retend";
import { Icon } from "squire-ui";

import { AppLink } from "@/components/ui/AppLink";
import { ErrorToast } from "@/components/ui/ErrorToast";
import { renameConversation } from "@/platform/desktopClient";
import { LOCAL_DEVICE } from "@/platform/deviceScope";
import { useChat } from "@/scopes/ChatScope";
import { routinePath } from "@/scopes/RoutinesScope";
import { useAutoFocus } from "@/utils/hooks";
import { renameFieldKeyDown } from "@/utils/renameField";

import { RoutineRunsMenu } from "./RoutineRunsMenu";

import classes from "./Chat.module.css";

interface HeaderTitleProps {
  title: Cell<string>;
}

/**
 * The conversation's title, edited in place: click to edit, and leaving the field saves. Enter
 * saves, Escape restores, and an empty title keeps the old one.
 */
function HeaderTitle(props: HeaderTitleProps) {
  const { title } = props;
  const { selected, conversationUpdated } = useChat();
  const inputRef = Cell.source<HTMLInputElement | null>(null);
  const buttonRef = Cell.source<HTMLButtonElement | null>(null);
  const editing = Cell.source(false);
  const draft = Cell.source("");
  const rename = Cell.task(async (next: string) => {
    const ref = selected.peek();
    if (ref === null) return;
    const updated = await renameConversation(ref.device, ref.id, next);
    conversationUpdated(ref, updated);
  });
  const buttonLabel = Cell.derived(() => `Rename chat: ${title.get()}`);
  // Enter or Escape ends the edit from the keyboard: put focus back on the title, not the page.
  let refocusTitle = false;

  const startEdit = () => {
    Cell.batch(() => {
      draft.set(title.peek());
      editing.set(true);
    });
  };
  const cancelEdit = () => {
    editing.set(false);
  };
  const saveEdit = () => {
    if (!editing.peek()) return;
    const next = draft.peek().trim();
    editing.set(false);
    if (next === "" || next === title.peek()) return;
    void rename.runWith(next);
  };
  const handleInput = (event: Event) => {
    draft.set((event.currentTarget as HTMLInputElement).value);
  };
  // The sidebar rename's keys: Enter saves, Escape cancels.
  const handleKeyDown = renameFieldKeyDown({
    onCommit: () => {
      refocusTitle = true;
      saveEdit();
    },
    onCancel: () => {
      refocusTitle = true;
      cancelEdit();
    },
  });

  useAutoFocus(inputRef, { selection: "all" });
  onConnected(buttonRef, (button) => {
    if (!refocusTitle) return;
    refocusTitle = false;
    button.focus();
  });
  selected.listen(() => {
    if (editing.peek()) editing.set(false);
  });

  return (
    <>
      <ErrorToast error={rename.error} />
      {If(editing, {
        true: () => (
          <span data-value={draft} class={classes.paneBarTitleSizer}>
            <input
              ref={inputRef}
              type="text"
              aria-label="Chat title"
              value={draft}
              spellcheck={false}
              class={[classes.paneBarTitleText, classes.paneBarTitleInput]}
              onInput={handleInput}
              onBlur={saveEdit}
              onKeyDown={handleKeyDown}
            />
          </span>
        ),
        false: () => (
          <button
            ref={buttonRef}
            type="button"
            aria-label={buttonLabel}
            title={title}
            class={classes.paneBarTitleText}
            onClick={startEdit}
          >
            {title}
          </button>
        ),
      })}
    </>
  );
}

interface ChatPaneHeaderProps {
  title: Cell<string>;
  /** True in a split: the header shows the pane's focus and a button to remove the pane. */
  split: Cell<boolean>;
  focused: Cell<boolean>;
  /** Leave room for the sidebar's floating toggle, which sits over this header's start. */
  clearToggle: Cell<boolean>;
  onRemoveFromSplit: () => void;
}

/**
 * Every chat's header, the same alone and in a split; a split adds the pane's focus mark and its
 * close button. A routine's conversation also links to its routine and, for an ongoing
 * routine, lists its runs.
 */
export function ChatPaneHeader(props: ChatPaneHeaderProps) {
  const { title, split, focused, clearToggle, onRemoveFromSplit } = props;
  const { snapshot, selected, switching } = useChat();
  const conversation = Cell.derived(() => snapshot.get()?.conversation ?? null);
  const isRoutine = Cell.derived(() => {
    const conv = conversation.get();
    return conv !== null && (conv.routineId !== null || conv.routineDeleted);
  });
  const routineDeleted = Cell.derived(() => conversation.get()?.routineDeleted === true);
  const routineName = Cell.derived(() => conversation.get()?.routineName ?? "Routine");
  const routineHref = Cell.derived(() => {
    const conv = conversation.get();
    if (!conv || conv.routineId === null || conv.routineDeleted) return null;
    const device = selected.get()?.device ?? LOCAL_DEVICE;
    return routinePath(conv.routineId, device);
  });
  const isOngoing = Cell.derived(() => conversation.get()?.routineMode === "ongoing");

  const stopActivate = (event: PointerEvent) => event.stopPropagation();

  return (
    <header
      data-focused={focused}
      data-split={split}
      data-clear-toggle={clearToggle}
      data-pending={switching}
      class={classes.paneBar}
    >
      <span class={classes.paneBarTitle}>
        {If(split, () => (
          <span aria-hidden="true" data-focused={focused} class={classes.paneFocusDot} />
        ))}
        {If(isRoutine, () => (
          <Icon name="routine" aria-hidden="true" class={classes.paneBarRoutineMark} />
        ))}
        <HeaderTitle title={title} />
      </span>
      <span class={classes.paneBarActions}>
        {If(routineDeleted, () => (
          <span class={classes.paneBarNote}>Routine deleted</span>
        ))}
        {If(routineHref, (href) => (
          <AppLink href={href} title={routineName} class={classes.paneBarAction}>
            Open routine
          </AppLink>
        ))}
        {If(isOngoing, () => (
          <RoutineRunsMenu />
        ))}
        {If(split, () => (
          <button
            type="button"
            title="Remove from split"
            aria-label="Remove from split"
            class={classes.paneBarCloseBtn}
            onPointerDown={stopActivate}
            onClick={onRemoveFromSplit}
          >
            <Icon name="cancel" aria-hidden="true" />
          </button>
        ))}
      </span>
    </header>
  );
}
