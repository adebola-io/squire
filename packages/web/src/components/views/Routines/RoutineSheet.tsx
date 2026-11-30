import { Cell, If } from "retend";
import { Button, Dialog, Icon } from "squire-ui";

import type { ConversationMode, ModelRef, TriggerInput } from "@/platform/desktopEvents";
import { LOCAL_DEVICE, type DeviceId } from "@/platform/deviceScope";
import { useRoutines, type RoutineSheetTarget, type SheetTrigger } from "@/scopes/RoutinesScope";
import { errorMessage } from "@/utils/misc";

import { EventTriggerForm } from "./EventTriggerForm";
import { eventDraftOf, type EventTriggerDraft } from "./eventTriggerUtils";
import { triggerInputOf } from "./routineModel";
import { IconButton, SheetHeader } from "./RoutineParts";
import { RoutineSheetFields } from "./RoutineSheetFields";
import { ScheduleEditorForm } from "./ScheduleEditorForm";
import { defaultScheduleDraft, scheduleDraftOf, type ScheduleDraft } from "./scheduleUtils";

import classes from "./Routines.module.css";

interface EditingScheduleTrigger {
  kind: "schedule";
  index: number | null;
  draft: ScheduleDraft;
}

interface EditingEventTrigger {
  kind: "event";
  index: number | null;
  draft: EventTriggerDraft | null;
}

type EditingTrigger = EditingScheduleTrigger | EditingEventTrigger;

function sheetTriggersOf(target: RoutineSheetTarget | null): SheetTrigger[] {
  if (target?.mode !== "edit") return [];
  return target.routine.triggers.map((trigger) => ({
    key: trigger.id,
    id: trigger.id,
    input: triggerInputOf(trigger),
    summary: trigger.summary,
    changed: false,
  }));
}

function useRoutineSheetForm() {
  const {
    sheet,
    closeSheet,
    create,
    saveEdit,
    runNow,
    pause,
    resume,
    archive,
    unarchive,
    requestDelete,
    eventSourcesFor,
  } = useRoutines();

  const device = Cell.source<DeviceId>(LOCAL_DEVICE);
  const name = Cell.source("");
  const instruction = Cell.source("");
  const triggers = Cell.source<SheetTrigger[]>([]);
  const conversationMode = Cell.source<ConversationMode>("ongoing");
  const readOnly = Cell.source(true);
  /** Null until chosen: a new routine then takes the default model. */
  const model = Cell.source<ModelRef | null>(null);
  const editing = Cell.source<EditingTrigger | null>(null);
  const attempted = Cell.source(false);
  const submitError = Cell.source<string | null>(null);
  let nextKey = 0;

  const submitRoutine = Cell.task(async (target: RoutineSheetTarget) => {
    submitError.set(null);
    const trimmedName = name.peek().trim();
    const trimmedInstruction = instruction.peek().trim();
    const targetDevice = target.mode === "edit" ? target.device : device.peek();
    const picked = model.peek();

    try {
      if (target.mode === "edit") {
        const fields: {
          name?: string;
          instruction?: string;
          modelRef?: ModelRef;
        } = {};
        if (trimmedName !== target.routine.name) fields.name = trimmedName;
        if (trimmedInstruction !== target.routine.instruction) {
          fields.instruction = trimmedInstruction;
        }
        const current = target.routine.model;
        if (
          picked &&
          (picked.profileId !== current.profileId || picked.modelId !== current.modelId)
        ) {
          fields.modelRef = picked;
        }
        await saveEdit(target.device, target.routine, {
          fields,
          triggers: triggers.peek(),
        });
        return;
      }

      await create(targetDevice, {
        name: trimmedName,
        instruction: trimmedInstruction,
        conversationMode: conversationMode.peek(),
        readOnly: readOnly.peek(),
        modelRef: picked,
        triggers: triggers.peek().map((item) => item.input),
      });
    } catch (error) {
      submitError.set(errorMessage(error, "Could not save routine."));
      throw error;
    }
  });

  sheet.listen((target) => {
    const targetDevice = target?.device ?? LOCAL_DEVICE;
    Cell.batch(() => {
      const routine = target?.mode === "edit" ? target.routine : null;
      device.set(targetDevice);
      name.set(routine?.name ?? "");
      instruction.set(routine?.instruction ?? "");
      triggers.set(sheetTriggersOf(target));
      conversationMode.set(routine?.conversationMode ?? "ongoing");
      readOnly.set(routine?.readOnly ?? true);
      model.set(routine?.model ?? null);
      editing.set(null);
      attempted.set(false);
      submitError.set(null);
    });
    if (target !== null) eventSourcesFor(targetDevice).refresh();
  });

  const setDevice = (next: DeviceId) => {
    if (device.peek() === next) return;
    Cell.batch(() => {
      device.set(next);
      // Model IDs belong to the computer they were listed on.
      model.set(null);
      triggers.set(triggers.peek().filter((item) => item.input.kind !== "event"));
    });
    eventSourcesFor(next).refresh();
  };

  const nameError = Cell.derived(() =>
    attempted.get() && name.get().trim() === "" ? "Enter a routine name." : null,
  );
  const instructionError = Cell.derived(() =>
    attempted.get() && instruction.get().trim() === ""
      ? "Write the instruction each run should follow."
      : null,
  );
  const triggersError = Cell.derived(() =>
    attempted.get() && triggers.get().length === 0
      ? "Add at least one trigger so Squire knows when to run this routine."
      : null,
  );
  const blocked = Cell.derived(
    () =>
      nameError.get() !== null ||
      instructionError.get() !== null ||
      triggersError.get() !== null ||
      submitRoutine.pending.get(),
  );

  const handleSubmit = () => {
    const target = sheet.peek();
    if (!target) return;
    attempted.set(true);
    if (
      name.peek().trim() === "" ||
      instruction.peek().trim() === "" ||
      triggers.peek().length === 0
    ) {
      return;
    }
    void submitRoutine.runWith(target).catch(() => {
      // Shown via `submitError`.
    });
  };

  return {
    sheet,
    closeSheet,
    device,
    setDevice,
    name,
    instruction,
    triggers,
    conversationMode,
    readOnly,
    model,
    editing,
    nameError,
    instructionError,
    triggersError,
    submitError,
    blocked,
    submitting: submitRoutine.pending,
    handleOpenChange: (open: boolean) => {
      if (!open && !submitRoutine.pending.peek()) closeSheet();
    },
    openScheduleAdd: () =>
      editing.set({ kind: "schedule", index: null, draft: defaultScheduleDraft() }),
    openEventAdd: () => editing.set({ kind: "event", index: null, draft: null }),
    openTriggerEdit: (index: number) => {
      const { input } = triggers.peek()[index];
      if (input.kind === "event") {
        editing.set({ kind: "event", index, draft: eventDraftOf(input.spec) });
      } else {
        editing.set({ kind: "schedule", index, draft: scheduleDraftOf(input) });
      }
    },
    closeSubEditor: () => editing.set(null),
    saveTrigger: (input: TriggerInput, summary: string) => {
      const currentEditing = editing.peek();
      if (!currentEditing) return;
      const list = triggers.peek();
      if (currentEditing.index === null) {
        triggers.set([...list, { key: `new-${++nextKey}`, input, summary, changed: false }]);
      } else {
        const next = [...list];
        const prev = next[currentEditing.index];
        next[currentEditing.index] = {
          ...prev,
          input,
          summary,
          changed: prev.id !== undefined,
        };
        triggers.set(next);
      }
      editing.set(null);
    },
    removeTrigger: (key: string) => {
      triggers.set(triggers.peek().filter((item) => item.key !== key));
    },
    handleSubmit,
    runNow,
    pause,
    resume,
    archive,
    unarchive,
    requestDelete,
  };
}

export type RoutineSheetForm = ReturnType<typeof useRoutineSheetForm>;

interface RoutineEditActionsProps {
  target: RoutineSheetTarget;
  form: RoutineSheetForm;
}

/** Icon actions in the edit sheet's header: Run now, Pause/Resume, Archive/Unarchive, Delete. */
function RoutineEditActions(props: RoutineEditActionsProps) {
  const { target, form } = props;
  if (target.mode !== "edit") return null;
  const { routine, device } = target;
  const canRunNow = routine.state === "active" || routine.state === "paused";
  const isPaused = routine.state === "paused";
  const isArchived = routine.state === "archived";

  return (
    <div role="toolbar" aria-label="Routine actions" class={classes.sheetHeadActions}>
      {If(canRunNow, () => (
        <IconButton
          icon="bolt"
          label="Run now"
          onClick={() => void form.runNow(device, routine.id)}
        />
      ))}
      {If(!isArchived, () =>
        If(isPaused, {
          true: () => (
            <IconButton
              icon="start"
              label="Resume"
              onClick={() => void form.resume(device, routine.id)}
            />
          ),
          false: () => (
            <IconButton
              icon="pause"
              label="Pause"
              onClick={() => void form.pause(device, routine.id)}
            />
          ),
        }),
      )}
      {If(isArchived, {
        true: () => (
          <IconButton
            icon="unarchive"
            label="Unarchive"
            onClick={() => void form.unarchive(device, routine.id)}
          />
        ),
        false: () => (
          <IconButton
            icon="archive"
            label="Archive"
            onClick={() => void form.archive(device, routine.id)}
          />
        ),
      })}
      <IconButton
        icon="trash"
        label="Delete routine"
        class={classes.dangerButton}
        onClick={() => form.requestDelete(device, routine)}
      />
    </div>
  );
}

/** Modal sheet for creating or editing a routine, with inline schedule and event sub-editors (§7.3). */
export function RoutineSheet() {
  const form = useRoutineSheetForm();
  const isOpen = Cell.derived(() => form.sheet.get() !== null);

  return (
    <Dialog id="routine-sheet-dialog" open={isOpen} onOpenChange={form.handleOpenChange}>
      <Dialog.Content class={classes.sheet}>
        {If(form.sheet, (target) => {
          const isCreate = target.mode === "create";
          const title = isCreate ? "New routine" : target.routine.name;
          const backLabel = isCreate ? "Back to new routine" : "Back to routine";
          const submitLabel = isCreate ? "Create routine" : "Save changes";

          return If(form.editing, {
            true: (step) => {
              const stepSubmitLabel = step.index === null ? "Add trigger" : "Save trigger";
              return If(step.kind === "schedule", {
                true: () => (
                  <ScheduleEditorForm
                    device={form.device.peek()}
                    initial={(step as EditingScheduleTrigger).draft}
                    submitLabel={stepSubmitLabel}
                    backLabel={backLabel}
                    onBack={form.closeSubEditor}
                    onClose={form.closeSheet}
                    onSave={form.saveTrigger}
                  />
                ),
                false: () => (
                  <EventTriggerForm
                    device={form.device.peek()}
                    initial={(step as EditingEventTrigger).draft}
                    submitLabel={stepSubmitLabel}
                    backLabel={backLabel}
                    onBack={form.closeSubEditor}
                    onClose={form.closeSheet}
                    onSave={form.saveTrigger}
                  />
                ),
              });
            },
            false: () => (
              <form class={classes.sheetForm} onSubmit--prevent={form.handleSubmit}>
                <SheetHeader
                  title={title}
                  actions={<RoutineEditActions target={target} form={form} />}
                  onClose={form.closeSheet}
                />
                {If(form.submitError, (message) => (
                  <p role="alert" class={[classes.ferror, classes.sheetErrorBanner]}>
                    <Icon name="alert" aria-hidden="true" />
                    <span>{message}</span>
                  </p>
                ))}
                <RoutineSheetFields form={form} isCreate={isCreate} />
                <footer class={classes.sheetFoot}>
                  <Button
                    type="button"
                    variant="ghost"
                    data-tone="subtle"
                    disabled={form.submitting}
                    class={classes.button}
                    onClick={form.closeSheet}
                  >
                    Cancel
                  </Button>
                  <Button
                    type="submit"
                    disabled={form.blocked}
                    loading={form.submitting}
                    data-tone="primary"
                    class={classes.button}
                  >
                    {submitLabel}
                  </Button>
                </footer>
              </form>
            ),
          });
        })}
      </Dialog.Content>
    </Dialog>
  );
}
