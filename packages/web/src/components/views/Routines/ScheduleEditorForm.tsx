import { Cell, If } from "retend";
import { Button, FadeScroll, Icon } from "squire-ui";

import { describeRoutineTrigger } from "@/platform/desktopClient";
import type { TriggerInput } from "@/platform/desktopEvents";
import type { DeviceId } from "@/platform/deviceScope";
import { errorMessage } from "@/utils/misc";

import { SheetHeader } from "./RoutineParts";
import { ScheduleEndingFields } from "./ScheduleEndingFields";
import { ScheduleFrequencyFields } from "./ScheduleFrequencyFields";
import { scheduleDraftToTriggerInput, type ScheduleDraft, type WeekdayCode } from "./scheduleUtils";

import classes from "./Routines.module.css";

/** The server's summary of the trigger being edited, or why it is invalid. */
type Preview = { summary: string; error: null } | { summary: null; error: string };

function useScheduleDraftState(
  device: DeviceId,
  initial: ScheduleDraft,
  onSave: (trigger: TriggerInput, summary: string) => void,
) {
  const frequency = Cell.source(initial.frequency);
  const interval = Cell.source(initial.interval);
  const date = Cell.source(initial.date);
  const anchor = initial.anchor;
  const time = Cell.source(initial.time);
  const weekdays = Cell.source<WeekdayCode[]>(initial.weekdays);
  const monthDay = Cell.source(initial.monthDay);
  const ending = Cell.source(initial.ending);
  const endDate = Cell.source(initial.endDate);
  const endCount = Cell.source(initial.endCount);

  const isRecurring = Cell.derived(() => frequency.get() !== "once");
  const currentDraft = Cell.derived(
    (): ScheduleDraft => ({
      frequency: frequency.get(),
      interval: interval.get(),
      date: date.get(),
      anchor,
      time: time.get(),
      weekdays: weekdays.get(),
      monthDay: monthDay.get(),
      ending: ending.get(),
      endDate: endDate.get(),
      endCount: endCount.get(),
    }),
  );
  const input = Cell.derived(() => scheduleDraftToTriggerInput(currentDraft.get()));
  const preview = Cell.derivedAsync(async (get): Promise<Preview> => {
    try {
      return { summary: await describeRoutineTrigger(device, get(input)), error: null };
    } catch (error) {
      return { summary: null, error: errorMessage(error, "This schedule is not valid.") };
    }
  });
  const error = Cell.derivedAsync(async (get) => (await get(preview)).error);
  const invalid = Cell.derivedAsync(async (get) => (await get(error)) !== null);

  const handleToggleDay = (code: WeekdayCode) => {
    const current = weekdays.peek();
    if (current.includes(code)) {
      if (current.length > 1) weekdays.set(current.filter((d) => d !== code));
    } else {
      weekdays.set([...current, code]);
    }
  };
  const handleSubmit = async () => {
    const { summary } = await preview.get();
    if (summary !== null) onSave(input.get(), summary);
  };

  return {
    frequency,
    interval,
    date,
    time,
    weekdays,
    monthDay,
    ending,
    endDate,
    endCount,
    isRecurring,
    error,
    invalid,
    handleToggleDay,
    handleSubmit,
  };
}

interface ScheduleEditorFormProps {
  device: DeviceId;
  initial: ScheduleDraft;
  submitLabel: string;
  backLabel: string;
  onBack: () => void;
  onClose: () => void;
  onSave: (trigger: TriggerInput, summary: string) => void;
}

/** The schedule trigger editor: "Repeat" and, for a repeating schedule, "Ending". */
export function ScheduleEditorForm(props: ScheduleEditorFormProps) {
  const { device, initial, submitLabel, backLabel, onBack, onClose, onSave } = props;
  const draft = useScheduleDraftState(device, initial, onSave);
  const handleSubmit = () => void draft.handleSubmit();

  return (
    <form class={classes.sheetForm} onSubmit--prevent={handleSubmit}>
      <SheetHeader
        title={
          <>
            <Icon name="clock" aria-hidden="true" />
            <span>Schedule</span>
          </>
        }
        backLabel={backLabel}
        onBack={onBack}
        onClose={onClose}
      />
      <FadeScroll class={classes.stepScroll}>
        <section aria-labelledby="schedule-repeat-heading" class={classes.stepSection}>
          <h2 id="schedule-repeat-heading" class={classes.sectionHeading}>
            Repeat
          </h2>
          <ScheduleFrequencyFields
            frequency={draft.frequency}
            interval={draft.interval}
            date={draft.date}
            time={draft.time}
            weekdays={draft.weekdays}
            monthDay={draft.monthDay}
            onFrequencyChange={(v) => draft.frequency.set(v)}
            onIntervalChange={(n) => draft.interval.set(n)}
            onDateChange={(v) => draft.date.set(v)}
            onTimeChange={(v) => draft.time.set(v)}
            onToggleDay={draft.handleToggleDay}
            onMonthDayChange={(n) => draft.monthDay.set(n)}
          />
          {If(draft.error, (message) => (
            <p role="alert" class={classes.ferror}>
              <Icon name="alert" aria-hidden="true" />
              <span>{message}</span>
            </p>
          ))}
        </section>
        {If(draft.isRecurring, () => (
          <ScheduleEndingFields
            ending={draft.ending}
            endDate={draft.endDate}
            endCount={draft.endCount}
            onEndingChange={(v) => draft.ending.set(v)}
            onEndDateChange={(v) => draft.endDate.set(v)}
            onEndCountChange={(n) => draft.endCount.set(n)}
          />
        ))}
      </FadeScroll>
      <footer class={classes.sheetFoot}>
        <Button variant="ghost" data-tone="subtle" class={classes.button} onClick={onBack}>
          Cancel
        </Button>
        <Button type="submit" disabled={draft.invalid} data-tone="primary" class={classes.button}>
          {submitLabel}
        </Button>
      </footer>
    </form>
  );
}
