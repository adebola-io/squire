import { Cell, If } from "retend";
import { Button } from "squire-ui";

import { ErrorToast } from "@/components/ui/ErrorToast";

import editor from "../SettingsEditor.module.css";
import classes from "./Personalization.module.css";

interface PersonalizationFooterProps {
  busy: Cell<boolean>;
  dirty: Cell<boolean>;
  error: Cell<string | null>;
  success: Cell<boolean>;
}

export function PersonalizationFooter(props: PersonalizationFooterProps) {
  const { busy, dirty, error, success } = props;
  const disabled = Cell.derived(() => busy.get() || !dirty.get());
  const buttonLabel = Cell.derived(() => (busy.get() ? "Saving…" : "Save changes"));
  const showSuccess = Cell.derived(() => success.get() && !dirty.get());
  return (
    <div class={classes.footer}>
      <p class={classes.hint}>Changes apply to new conversations.</p>
      <div class={classes.actions}>
        <ErrorToast error={error} />
        {If(showSuccess, () => (
          <p role="status" class={editor.success}>
            Changes saved.
          </p>
        ))}
        <Button type="submit" disabled={disabled} class={[editor.saveButton, classes.saveButton]}>
          {buttonLabel}
        </Button>
      </div>
    </div>
  );
}
