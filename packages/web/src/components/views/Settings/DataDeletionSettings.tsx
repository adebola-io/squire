import { Cell, If } from "retend";
import { Button, Field, Input } from "squire-ui";

import { ConfirmDeleteDialog } from "@/components/ui/ConfirmDeleteDialog/ConfirmDeleteDialog";
import {
  deleteAllConversations,
  deleteAllPlugins,
  deleteAllThreads,
} from "@/platform/desktopClient";
import type { BulkDeleteResult } from "@/platform/desktopClient";

import { SettingRow } from "./SettingRow";
import { useSettings } from "./SettingsScope";

import classes from "./DataDeletionSettings.module.css";
import editorClasses from "./SettingsEditor.module.css";

interface DeleteSettingProps {
  title: string;
  hint: string;
  warning: string;
  action: () => Promise<BulkDeleteResult>;
  unit: string;
}

function DeleteSetting(props: DeleteSettingProps) {
  const { title, hint, warning, action, unit } = props;
  const open = Cell.source(false);
  const confirmation = Cell.source("");
  const success = Cell.source<string | null>(null);
  const deletion = Cell.task(action);
  const canDelete = Cell.derived(() => confirmation.get() === "DELETE" && !deletion.pending.get());
  const cannotDelete = Cell.derived(() => !canDelete.get());
  const submitLabel = Cell.derived(() => (deletion.pending.get() ? "Deleting…" : title));
  const dialogId = `delete-all-${unit}-${crypto.randomUUID()}`;

  const setOpen = (next: boolean) => {
    if (deletion.pending.get()) return;
    Cell.batch(() => {
      open.set(next);
      confirmation.set("");
      if (next) {
        deletion.error.set(null);
        success.set(null);
      }
    });
  };

  const confirm = async () => {
    if (!canDelete.get()) return;
    const result = await deletion.runWith(null);
    if (result != null) {
      success.set(`Deleted ${result.deleted} ${unit}.`);
      setOpen(false);
    }
  };
  const handleCancel = () => setOpen(false);
  const handleConfirm = () => void confirm();

  return (
    <SettingRow
      label={title}
      hint={
        <>
          <p>{hint}</p>
          {If(success, (message) => (
            <p role="status" class={classes.success}>
              {message}
            </p>
          ))}
        </>
      }
    >
      <ConfirmDeleteDialog
        id={dialogId}
        open={open}
        trigger={
          <Button type="button" variant="outline" class={classes.trigger}>
            {title}
          </Button>
        }
        title={`${title}?`}
        message={warning}
        confirmLabel={submitLabel}
        confirmDisabled={cannotDelete}
        busy={deletion.pending}
        error={deletion.error}
        onOpenChange={setOpen}
        onCancel={handleCancel}
        onConfirm={handleConfirm}
      >
        <Field id={`${dialogId}-confirm`} class={classes.field}>
          <Field.Label class={classes.confirmLabel}>Type DELETE to confirm</Field.Label>
          <Input
            type="text"
            spellcheck={false}
            value={confirmation}
            class={classes.confirmInput}
            onChange={(next) => confirmation.set(next)}
          />
        </Field>
      </ConfirmDeleteDialog>
    </SettingRow>
  );
}

export function DataDeletionSettings() {
  const { device } = useSettings();

  return (
    <section aria-label="Delete data" class={editorClasses.group}>
      <h2 class={editorClasses.groupHeading}>Delete data</h2>
      <div class={editorClasses.groupFields}>
        <DeleteSetting
          title="Delete all plugins"
          hint="Remove every installed plugin, its settings, credentials and stored data."
          warning="All installed plugins and their local data will be permanently removed. This cannot be undone."
          unit="plugins"
          action={() => deleteAllPlugins(device.get())}
        />
        <DeleteSetting
          title="Delete all chats"
          hint="Remove all local chats, messages and their attachments."
          warning="All chats, messages and their attachments will be permanently removed. Active chats will be stopped before deletion. This cannot be undone."
          unit="chats"
          action={() => deleteAllConversations(device.get())}
        />
        <DeleteSetting
          title="Delete all threads"
          hint="Remove external-agent thread history and recorded tool calls."
          warning="All recorded connection threads, tool calls and their saved results will be permanently removed. This does not sign you out. This cannot be undone."
          unit="threads"
          action={() => deleteAllThreads(device.get())}
        />
      </div>
    </section>
  );
}
