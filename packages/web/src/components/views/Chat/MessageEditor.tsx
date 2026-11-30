import { Textarea } from "innate-ui";
import { Cell } from "retend";

import { useAutoFocus } from "@/utils/hooks";

import classes from "./Chat.module.css";

interface MessageEditorProps {
  draft: Cell<string>;
  busy: Cell<boolean>;
  submitLabel: string;
  onDraftChange: (value: string) => void;
  onSave: () => Promise<void>;
  onCancel: () => void;
}

/**
 * The bubble, editable in place: same spot, same surface. The field sizes to its text with CSS
 * `field-sizing`, growing only as the text does and wrapping at the bubble's cap. Cancel and Send
 * sit under it. Enter sends, Shift+Enter inserts a newline, and Escape cancels.
 */
export function MessageEditor(props: MessageEditorProps) {
  const { draft, busy, submitLabel, onDraftChange, onSave, onCancel } = props;
  const inputRef = Cell.source<HTMLTextAreaElement | null>(null);
  const submitDisabled = Cell.derived(() => {
    return busy.get() || draft.get().trim() === "";
  });
  const handleInput = (event: Event) => {
    onDraftChange((event.currentTarget as HTMLTextAreaElement).value);
  };
  const onKeyDown = (event: KeyboardEvent) => {
    // Keys pressed while an input method is composing belong to it: Escape dismisses the
    // candidate list and Enter confirms it.
    if (event.isComposing) {
      return;
    }
    if (event.key === "Escape") {
      onCancel();
      return;
    }
    if (event.key !== "Enter" || event.shiftKey) {
      return;
    }
    // Enter sends; Shift+Enter keeps the textarea's newline.
    event.preventDefault();
    void onSave();
  };

  // Place the caret at the end when editing starts.
  useAutoFocus(inputRef, { selection: "end" });

  return (
    <form aria-busy={busy} class={classes.editForm} onSubmit--prevent={onSave}>
      <div class={[classes.userBubble, classes.editBubble]}>
        <Textarea
          ref={inputRef}
          value={draft}
          rows={1}
          aria-label="Edit message"
          disabled={busy}
          class={classes.editInput}
          onInput={handleInput}
          onKeyDown={onKeyDown}
        />
      </div>
      <div class={classes.editActions}>
        <button
          type="button"
          disabled={busy}
          title="Cancel (Esc)"
          class={classes.editCancel}
          onClick={onCancel}
        >
          Cancel
        </button>
        <button
          type="submit"
          disabled={submitDisabled}
          title={`${submitLabel} (Enter)`}
          class={classes.editSubmit}
        >
          {submitLabel}
        </button>
      </div>
    </form>
  );
}
