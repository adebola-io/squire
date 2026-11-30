import { Cell, If } from "retend";
import type { JSX } from "retend/jsx-runtime";
import { Button, Dialog, Icon } from "squire-ui";

import { ErrorToast } from "@/components/ui/ErrorToast";

import classes from "./ConfirmDeleteDialog.module.css";

interface ConfirmDeleteDialogProps {
  /** Native dialog id; pages that hold several confirmations need distinct ones. */
  id: string;
  open: JSX.ValueOrCell<boolean>;
  onOpenChange: (open: boolean) => void;
  /** The question in the header, such as "Delete this chat?". */
  title: JSX.Children;
  /** What goes, in one sentence. */
  message: JSX.Children;
  /** Extra controls under the message, such as a "type DELETE" field. */
  children?: JSX.Children;
  /** Text on the destructive button. */
  confirmLabel?: JSX.ValueOrCell<string | undefined>;
  /** Holds the destructive button back until the body's instructions are followed. */
  confirmDisabled?: JSX.ValueOrCell<boolean>;
  /** The work the destructive button runs; while it runs the dialog holds itself open. */
  busy: Cell<boolean>;
  /** The action's failure, toasted over the dialog. Omit when the page already reports it. */
  error?: Parameters<typeof ErrorToast>[0]["error"];
  /** A button that opens the dialog, for confirmations not opened from a menu. */
  trigger?: JSX.Children;
  onCancel: () => void;
  onConfirm: () => void;
}

/** The confirmation behind every destructive action in the app. */
export function ConfirmDeleteDialog(props: ConfirmDeleteDialogProps) {
  const {
    id,
    open,
    onOpenChange,
    title,
    message,
    children,
    confirmLabel = "Delete",
    confirmDisabled = false,
    busy,
    error,
    trigger,
    onCancel,
    onConfirm,
  } = props;

  // Closing mid-delete would leave the work running with nowhere to report back to.
  const handleOpenChange = (next: boolean) => {
    if (!next && busy.get()) return;
    onOpenChange(next);
  };
  const hasTrigger = trigger !== undefined;
  // A dialog whose page already reports the failure has nothing to say here.
  const failure = error ?? Cell.source<string | null>(null);

  return (
    <Dialog id={id} open={open} onOpenChange={handleOpenChange}>
      {If(hasTrigger, () => (
        <Dialog.Trigger>{trigger}</Dialog.Trigger>
      ))}
      <Dialog.Content size="larger" class={classes.dialog}>
        <form aria-busy={busy} class={classes.form} onSubmit--prevent={onConfirm}>
          <header class={classes.head}>
            <Dialog.Title class={classes.title}>{title}</Dialog.Title>
            <Button
              variant="ghost"
              type="button"
              title="Close dialog"
              aria-label="Close dialog"
              disabled={busy}
              class={classes.close}
              onClick={onCancel}
            >
              <Icon name="cancel" aria-hidden="true" />
            </Button>
          </header>
          <div class={classes.body}>
            <p class={classes.message}>{message}</p>
            {children}
          </div>
          <footer class={classes.foot}>
            <Button
              variant="outline"
              type="button"
              disabled={busy}
              class={classes.button}
              onClick={onCancel}
            >
              Cancel
            </Button>
            <Button
              type="submit"
              variant="outline"
              loading={busy}
              disabled={confirmDisabled}
              data-tone="danger"
              class={classes.button}
            >
              {confirmLabel}
            </Button>
          </footer>
          <ErrorToast error={failure} />
        </form>
      </Dialog.Content>
    </Dialog>
  );
}
