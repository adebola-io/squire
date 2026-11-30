import { Cell, If, onSetup } from "retend";
import { Icon } from "squire-ui";

import { AppLink } from "@/components/ui/AppLink";
import { ErrorToast } from "@/components/ui/ErrorToast";
import { renameConversation } from "@/platform/desktopClient";
import { LOCAL_DEVICE } from "@/platform/deviceScope";
import { useChat } from "@/scopes/ChatScope";
import { routinePath } from "@/scopes/RoutinesScope";

import { RoutineRunsMenu } from "./RoutineRunsMenu";

import classes from "./Chat.module.css";

interface HeaderTitleProps {
  title: Cell<string>;
}

/**
 * The conversation's title, edited in place: click to edit, and leaving the field saves. Enter
 * saves, Escape restores, and an empty title keeps the old one. The text is set by hand rather
 * than bound, so an edit in progress is never overwritten.
 */
function HeaderTitle(props: HeaderTitleProps) {
  const { title } = props;
  const { selected, conversationUpdated } = useChat();
  const field = Cell.source<HTMLElement | null>(null);
  const rename = Cell.task(async (next: string) => {
    const ref = selected.peek();
    if (ref === null) return;
    const updated = await renameConversation(ref.device, ref.id, next);
    conversationUpdated(ref, updated);
  });

  const show = (text: string) => {
    const element = field.peek();
    if (element !== null && element !== document.activeElement) element.textContent = text;
  };
  // Like the sidebar's rename: the whole title is selected, ready to type over. A frame later, so
  // the click that focused the field does not collapse the selection to a caret.
  const handleFocus = (event: FocusEvent) => {
    const element = event.currentTarget as HTMLElement;
    requestAnimationFrame(() => {
      if (document.activeElement !== element) return;
      const range = document.createRange();
      range.selectNodeContents(element);
      const selection = getSelection();
      selection?.removeAllRanges();
      selection?.addRange(range);
    });
  };
  const handleBlur = (event: FocusEvent) => {
    const element = event.currentTarget as HTMLElement;
    const next = (element.textContent ?? "").trim();
    element.scrollLeft = 0;
    if (next === "" || next === title.peek()) {
      element.textContent = title.peek();
      return;
    }
    element.textContent = next;
    void rename.runWith(next);
  };
  const handleKeyDown = (event: KeyboardEvent) => {
    const element = event.currentTarget as HTMLElement;
    if (event.key === "Enter") {
      event.preventDefault();
      element.blur();
    } else if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      element.textContent = title.peek();
      element.blur();
    }
  };

  title.listen(show);
  field.listen(() => show(title.peek()));
  onSetup(() => show(title.peek()));

  return (
    <>
      <ErrorToast error={rename.error} />
      <span
        ref={field}
        role="textbox"
        aria-label="Chat title"
        title={title}
        contenteditable="plaintext-only"
        spellcheck={false}
        class={classes.paneBarTitleText}
        onFocus={handleFocus}
        onBlur={handleBlur}
        onKeyDown={handleKeyDown}
      />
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
