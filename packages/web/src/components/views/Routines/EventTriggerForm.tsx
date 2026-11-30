import { Cell, If, onSetup } from "retend";
import { Button, FadeScroll, Icon } from "squire-ui";

import {
  describeRoutineTrigger,
  listRoutineEventFilterValues,
  pluginIconUrl,
} from "@/platform/desktopClient";
import type { EventOption, EventSourceView, TriggerInput } from "@/platform/desktopEvents";
import type { DeviceId } from "@/platform/deviceScope";
import { useColorScheme } from "@/scopes/ColorSchemeScope";
import { useRoutines } from "@/scopes/RoutinesScope";
import { errorMessage } from "@/utils/misc";

import { EventFilterRows } from "./EventFilterRows";
import { EventOptionList } from "./EventOptionList";
import { EventProviderPicker } from "./EventProviderPicker";
import {
  eventDraftToTriggerInput,
  normalizePollInterval,
  type EventFilterDraft,
  type EventTriggerDraft,
} from "./eventTriggerUtils";
import { SheetHeader } from "./RoutineParts";

import classes from "./Routines.module.css";

interface EventTriggerFormProps {
  device: DeviceId;
  initial?: EventTriggerDraft | null;
  submitLabel: string;
  backLabel: string;
  onBack: () => void;
  onClose: () => void;
  onSave: (trigger: TriggerInput, summary: string) => void;
}

interface LoadFilterValuesArgs {
  pluginId: string;
  eventType: string;
  field: string;
}

function useEventTriggerState(props: EventTriggerFormProps) {
  const { device } = props;
  const { eventSourcesFor } = useRoutines();
  const sourceStore = eventSourcesFor(device);
  const { sources } = sourceStore;
  const selectedPluginId = Cell.source<string | null>(props.initial?.pluginId ?? null);
  const selectedEventId = Cell.source<string>(props.initial?.eventType ?? "");
  const pollIntervalSeconds = Cell.source<number | null>(
    props.initial?.pollIntervalSeconds ?? null,
  );
  const filterRows = Cell.source<EventFilterDraft[]>(props.initial?.filters ?? []);
  const suggestions = Cell.source<Record<string, string[]>>({});
  let nextFilterKey = (props.initial?.filters.length ?? 0) + 1;

  const loadValues = Cell.task(async (args: LoadFilterValuesArgs, signal: AbortSignal) => {
    const values = await listRoutineEventFilterValues(
      device,
      args.pluginId,
      args.eventType,
      args.field,
      signal,
    );
    if (signal.aborted || values.length === 0) return;
    suggestions.set({ ...suggestions.peek(), [args.field]: values });
  });

  const saveTrigger = Cell.task(async (input: TriggerInput) => {
    props.onSave(input, await describeRoutineTrigger(device, input));
  });

  const selectedSource = Cell.derived(() => {
    const id = selectedPluginId.get();
    return sources.get().find((s) => s.pluginId === id) ?? null;
  });
  const sourceEvents = Cell.derived(() => selectedSource.get()?.events ?? []);
  const selectedEvent = Cell.derived(
    () => sourceEvents.get().find((e) => e.id === selectedEventId.get()) ?? null,
  );
  const fields = Cell.derived(() => selectedEvent.get()?.filters ?? []);
  const saveError = Cell.derived(() => {
    const err = saveTrigger.error.get();
    return err ? errorMessage(err, "This trigger is not valid.") : null;
  });
  const submitDisabled = Cell.derived(
    () => (selectedEvent.get()?.delivery ?? null) === null || saveTrigger.pending.get(),
  );

  const reloadSources = () => sourceStore.refresh();
  onSetup(reloadSources);

  const newFilterRow = (field: EventOption["filters"][number]): EventFilterDraft => ({
    key: `f-${nextFilterKey++}`,
    field: field.name,
    label: field.label,
    operator: field.operators[0].value,
    rawValue: "",
  });

  const selectSource = (source: EventSourceView) => {
    Cell.batch(() => {
      selectedPluginId.set(source.pluginId);
      selectedEventId.set("");
      filterRows.set([]);
      suggestions.set({});
    });
  };

  const chooseEvent = (event: EventOption) => {
    Cell.batch(() => {
      selectedEventId.set(event.id);
      pollIntervalSeconds.set(event.delivery === "poll" ? normalizePollInterval(event) : null);
      filterRows.set([]);
      suggestions.set({});
    });
    const pluginId = selectedPluginId.peek();
    if (pluginId === null) return;
    for (const field of event.filters) {
      if (field.dynamicValues) {
        void loadValues.runWith({ pluginId, eventType: event.id, field: field.name });
      }
    }
  };

  const unusedFields = Cell.derived(() => {
    const used = new Set(filterRows.get().map((row) => row.field));
    return fields.get().filter((field) => !used.has(field.name));
  });
  const addFilter = (fieldName?: string) => {
    const available = unusedFields.peek();
    const next = fieldName ? available.find((field) => field.name === fieldName) : available[0];
    if (next) filterRows.set([...filterRows.peek(), newFilterRow(next)]);
  };

  const removeFilter = (key: string) => {
    filterRows.set(filterRows.peek().filter((row) => row.key !== key));
  };

  const updateFilter = (key: string, patch: Partial<EventFilterDraft>) => {
    filterRows.set(filterRows.peek().map((row) => (row.key === key ? { ...row, ...patch } : row)));
  };

  const handleSubmit = () => {
    const source = selectedSource.peek();
    const event = selectedEvent.peek();
    if (!source || !event) return;
    const input = eventDraftToTriggerInput({
      pluginId: source.pluginId,
      pluginName: source.pluginName,
      eventType: event.id,
      eventName: event.name,
      pollIntervalSeconds: event.delivery === "poll" ? pollIntervalSeconds.peek() : null,
      filters: filterRows.peek(),
    });
    void saveTrigger.runWith(input).catch(() => {
      // Shown through `saveError`.
    });
  };

  return {
    sources,
    loading: sourceStore.loading,
    loadError: sourceStore.error,
    saveError,
    selectedSource,
    sourceEvents,
    selectedEvent,
    selectedEventId,
    fields,
    unusedFields,
    filterRows,
    suggestions,
    pollIntervalSeconds,
    submitDisabled,
    reloadSources,
    selectSource,
    clearSource: () => selectedPluginId.set(null),
    chooseEvent,
    addFilter,
    removeFilter,
    updateFilter,
    setPollInterval: (secs: number) => pollIntervalSeconds.set(secs),
    handleSubmit,
  };
}

type EventTriggerState = ReturnType<typeof useEventTriggerState>;

interface EventConfigFormProps {
  device: DeviceId;
  source: EventSourceView;
  state: EventTriggerState;
  submitLabel: string;
  backLabel: string;
  onBack: () => void;
  onClose: () => void;
}

/** The chosen plugin's events, the polling cadence of a polled one, and its filters. */
function EventConfigForm(props: EventConfigFormProps) {
  const { device, source, state, submitLabel, backLabel, onBack, onClose } = props;
  const colorScheme = useColorScheme();
  const iconSrc = Cell.derived(() => pluginIconUrl(device, source.pluginId, colorScheme.get()));

  return (
    <form class={classes.sheetForm} onSubmit--prevent={state.handleSubmit}>
      <SheetHeader
        title={
          <>
            <img src={iconSrc} alt="" class={classes.brandIcon} />
            <span>{source.pluginName}</span>
          </>
        }
        backLabel={backLabel}
        actions={
          <Button
            variant="ghost"
            data-tone="ghost"
            class={classes.actionButton}
            onClick={state.clearSource}
          >
            <Icon name="refresh" aria-hidden="true" />
            <span>Change</span>
          </Button>
        }
        onBack={onBack}
        onClose={onClose}
      />
      <FadeScroll class={classes.stepScroll}>
        <EventOptionList
          events={state.sourceEvents}
          selectedId={state.selectedEventId}
          selectedEvent={state.selectedEvent}
          pollIntervalSeconds={state.pollIntervalSeconds}
          onChoose={state.chooseEvent}
          onPollIntervalChange={state.setPollInterval}
        />
        <EventFilterRows
          fields={state.fields}
          rows={state.filterRows}
          unusedFields={state.unusedFields}
          suggestions={state.suggestions}
          error={state.saveError}
          onAdd={state.addFilter}
          onRemove={state.removeFilter}
          onUpdate={state.updateFilter}
        />
      </FadeScroll>
      <footer class={classes.sheetFoot}>
        <Button variant="ghost" data-tone="subtle" class={classes.button} onClick={onBack}>
          Cancel
        </Button>
        <Button
          type="submit"
          disabled={state.submitDisabled}
          data-tone="primary"
          class={classes.button}
        >
          {submitLabel}
        </Button>
      </footer>
    </form>
  );
}

/** The plugin event editor: pick a plugin, then its event and filters. */
export function EventTriggerForm(props: EventTriggerFormProps) {
  const { device, submitLabel, backLabel, onBack, onClose } = props;
  const state = useEventTriggerState(props);

  return If(state.selectedSource, {
    true: (source) => (
      <EventConfigForm
        device={device}
        source={source}
        state={state}
        submitLabel={submitLabel}
        backLabel={backLabel}
        onBack={onBack}
        onClose={onClose}
      />
    ),
    false: () => (
      <EventProviderPicker
        device={device}
        sources={state.sources}
        loading={state.loading}
        error={state.loadError}
        backLabel={backLabel}
        onBack={onBack}
        onClose={onClose}
        onRetry={state.reloadSources}
        onSelect={state.selectSource}
      />
    ),
  });
}
