import { Cell } from "retend";
import { Field, Select, Toggle } from "squire-ui";

import type { ConversationMode } from "@/platform/desktopEvents";

import { conversationModeSummary, separateModeTitle } from "./routineModel";
import type { RoutineSheetForm } from "./RoutineSheet";

import classes from "./Routines.module.css";

interface RoutineModeSectionProps {
  form: RoutineSheetForm;
  subjectLabel: Cell<string | null>;
}

/** Conversation mode and read-only, chosen when creating a routine (§7.3). */
export function RoutineCreateOptions(props: RoutineModeSectionProps) {
  const { form, subjectLabel } = props;
  const separateTitle = Cell.derived(() => separateModeTitle(subjectLabel.get()));
  const handleModeChange = (mode: string) => form.conversationMode.set(mode as ConversationMode);
  const handleReadOnlyChange = (event: Event) => {
    form.readOnly.set((event.currentTarget as HTMLInputElement).checked);
  };

  // Two sections of the sheet, spaced like the others.
  return (
    <>
      <Field id="routine-sheet-mode" class={classes.fgroup}>
        <Field.Label class={classes.flabel}>Conversation</Field.Label>
        <Select
          id="routine-sheet-mode-select"
          value={form.conversationMode}
          onChange={handleModeChange}
        >
          <Select.Option value="ongoing">One ongoing conversation</Select.Option>
          <Select.Option value="separate">{separateTitle}</Select.Option>
        </Select>
      </Field>
      <Field id="routine-sheet-read-only" class={classes.toggleRow}>
        <span class={classes.toggleCopy}>
          <Field.Label class={classes.flabel}>Read-only</Field.Label>
          <Field.Description class={classes.hint}>
            Runs can&apos;t make changes with Plugin Actions or file tools.
          </Field.Description>
        </span>
        <Toggle on={form.readOnly} title="Read-only" onChange={handleReadOnlyChange} />
      </Field>
    </>
  );
}

/** Fixed conversation mode & read-only display shown on the edit sheet (§7.3). */
export function RoutineFixedSettings(props: RoutineModeSectionProps) {
  const { form, subjectLabel } = props;
  const fixedModeLabel = Cell.derived(() =>
    conversationModeSummary(form.conversationMode.get(), subjectLabel.get()),
  );
  const fixedReadOnlyLabel = Cell.derived(() =>
    form.readOnly.get() ? "Read-only" : "Can make changes",
  );

  return (
    <div class={classes.fixedSettings}>
      <dl class={classes.fixedSettingsList}>
        <div class={classes.fixedSettingsRow}>
          <dt class={classes.fixedSettingsLabel}>Conversation</dt>
          <dd class={classes.fixedSettingsValue}>{fixedModeLabel}</dd>
        </div>
        <div class={classes.fixedSettingsRow}>
          <dt class={classes.fixedSettingsLabel}>Permissions</dt>
          <dd class={classes.fixedSettingsValue}>{fixedReadOnlyLabel}</dd>
        </div>
      </dl>
    </div>
  );
}
