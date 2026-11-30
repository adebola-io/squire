import { Cell, If } from "retend";
import { FadeScroll, Field, Icon, Input, Textarea } from "squire-ui";

import { DevicePicker } from "@/components/ui/Device/DevicePicker";
import { ModelChooser } from "@/components/views/Chat/ModelChooser";
import type { ModelSource } from "@/components/views/Chat/modelSource";
import { useDevices } from "@/scopes/DevicesScope";
import { useRoutines } from "@/scopes/RoutinesScope";

import { subjectLabelForTriggers } from "./routineModel";
import type { RoutineSheetForm } from "./RoutineSheet";
import { RoutineCreateOptions, RoutineFixedSettings } from "./RoutineSheetModeSection";
import { RoutineSheetTriggers } from "./RoutineSheetTriggers";

import classes from "./Routines.module.css";

interface RoutineSheetModelProps {
  form: RoutineSheetForm;
}

/** The composer's model chooser, choosing for the routine on the sheet's computer. */
function RoutineSheetModel(props: RoutineSheetModelProps) {
  const { form } = props;
  const { modelSourceFor } = useRoutines();
  const providers = Cell.derivedAsync(async (get) => {
    return await get(modelSourceFor(get(form.device)).providers);
  });
  // Until one is chosen, a new routine takes the computer's default model.
  const selectedModel = Cell.derivedAsync(async (get) => {
    return get(form.model) ?? (await get(providers)).defaultModel ?? null;
  });
  const blocked = Cell.derived(() => false);
  const current = () => modelSourceFor(form.device.get());
  const source: ModelSource = {
    providers,
    modelDiscovery: {
      models: (profileId) => current().modelDiscovery.models(profileId),
      refresh: (profileId) => current().modelDiscovery.refresh(profileId),
    },
    refreshProviders: () => current().refreshProviders(),
    selectedModel,
    selectModel: (model) => form.model.set(model),
    blocked,
  };

  return (
    <div class={classes.modelRow}>
      <label for="routine-sheet-model-control" class={classes.flabel}>
        Model
      </label>
      <ModelChooser
        id="routine-sheet-model-control"
        side="bottom"
        source={source}
        class={classes.modelRowChooser}
      />
    </div>
  );
}

interface RoutineSheetFieldsProps {
  form: RoutineSheetForm;
  isCreate: boolean;
}

/** Form fields inside the routine sheet (§7.3). */
export function RoutineSheetFields(props: RoutineSheetFieldsProps) {
  const { form, isCreate } = props;
  const { multiple } = useDevices();
  const { eventSourcesFor } = useRoutines();

  const hasPairedDevices = Cell.derived(() => isCreate && multiple.get());
  const nameInvalid = Cell.derived(() => form.nameError.get() !== null);
  const instructionInvalid = Cell.derived(() => form.instructionError.get() !== null);
  const subjectLabel = Cell.derived(() => {
    const sources = eventSourcesFor(form.device.get()).sources.get();
    const inputs = form.triggers.get().map((t) => t.input);
    return subjectLabelForTriggers(inputs, sources);
  });

  const handleNameChange = (value: string) => form.name.set(value);
  const handleInstructionChange = (value: string) => form.instruction.set(value);

  return (
    <FadeScroll class={classes.sheetBody}>
      {If(hasPairedDevices, () => (
        <Field id="routine-sheet-device" class={classes.fgroup}>
          <Field.Label class={classes.flabel}>Device</Field.Label>
          <DevicePicker
            id="routine-sheet-device-select"
            value={form.device}
            label="Run on"
            onChange={form.setDevice}
          />
        </Field>
      ))}
      <Field id="routine-sheet-name" invalid={nameInvalid} class={classes.fgroup}>
        <Field.Label class={classes.flabel}>Name</Field.Label>
        <Input
          type="text"
          value={form.name}
          placeholder="e.g. Weekday morning inbox digest"
          class={classes.finput}
          onChange={handleNameChange}
        />
        <Field.ErrorMessage class={classes.ferror}>
          <Icon name="alert" aria-hidden="true" />
          <span>{form.nameError}</span>
        </Field.ErrorMessage>
      </Field>
      <RoutineSheetModel form={form} />
      <Field id="routine-sheet-instruction" invalid={instructionInvalid} class={classes.fgroup}>
        <Field.Label class={classes.flabel}>Instruction</Field.Label>
        <Textarea
          rows={4}
          value={form.instruction}
          placeholder="Write everything each run needs to know…"
          class={classes.finput}
          onChange={handleInstructionChange}
        />
        <Field.ErrorMessage class={classes.ferror}>
          <Icon name="alert" aria-hidden="true" />
          <span>{form.instructionError}</span>
        </Field.ErrorMessage>
      </Field>
      <RoutineSheetTriggers
        triggers={form.triggers}
        error={form.triggersError}
        onAddSchedule={form.openScheduleAdd}
        onAddEvent={form.openEventAdd}
        onEditTrigger={form.openTriggerEdit}
        onRemoveTrigger={form.removeTrigger}
      />
      {If(isCreate, {
        true: () => <RoutineCreateOptions form={form} subjectLabel={subjectLabel} />,
        false: () => <RoutineFixedSettings form={form} subjectLabel={subjectLabel} />,
      })}
    </FadeScroll>
  );
}
