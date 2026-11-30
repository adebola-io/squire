import { SegmentedTabs, TimePicker } from "innate-ui";
import { Cell, For, If } from "retend";
import { Field, Input } from "squire-ui";

import { DateControl } from "./ScheduleControls";
import type { ScheduleFrequency, WeekdayCode } from "./scheduleUtils";
import { ScheduleWeekdays } from "./ScheduleWeekdays";

import classes from "./Routines.module.css";

interface FrequencyOption {
  value: ScheduleFrequency;
  label: string;
}

const FREQUENCIES: FrequencyOption[] = [
  { value: "once", label: "Once" },
  { value: "daily", label: "Daily" },
  { value: "weekly", label: "Weekly" },
  { value: "monthly", label: "Monthly" },
];

/** Passes on an edit only once it is a whole number in range, so a half-typed value is kept. */
export function wholeNumber(min: number, max: number, onChange: (value: number) => void) {
  return (value: number) => {
    if (Number.isInteger(value) && value >= min && value <= max) onChange(value);
  };
}

function intervalUnit(frequency: ScheduleFrequency, interval: number): string {
  const plural = interval !== 1;
  if (frequency === "daily") return plural ? "days" : "day";
  if (frequency === "weekly") return plural ? "weeks" : "week";
  return plural ? "months" : "month";
}

export interface ScheduleFrequencyFieldsProps {
  frequency: Cell<ScheduleFrequency>;
  interval: Cell<number>;
  date: Cell<string>;
  time: Cell<string>;
  weekdays: Cell<WeekdayCode[]>;
  monthDay: Cell<number>;
  onFrequencyChange: (next: ScheduleFrequency) => void;
  onIntervalChange: (n: number) => void;
  onDateChange: (v: string) => void;
  onTimeChange: (v: string) => void;
  onToggleDay: (code: WeekdayCode) => void;
  onMonthDayChange: (n: number) => void;
}

interface ScheduleRowsProps extends ScheduleFrequencyFieldsProps {
  /** The cadence this panel shows. */
  shown: ScheduleFrequency;
}

/** The rows under one repeat cadence: when it runs, then which days for a weekly one. */
function ScheduleRows(props: ScheduleRowsProps) {
  const { shown, interval, date, time, weekdays, monthDay } = props;
  const { onIntervalChange, onDateChange, onTimeChange, onToggleDay, onMonthDayChange } = props;
  const isOnce = shown === "once";
  const unit = Cell.derived(() => intervalUnit(shown, interval.get()));

  return (
    <>
      <div class={classes.formRows}>
        {If(isOnce, {
          true: () => (
            <Field id="schedule-date" class={classes.formRow}>
              <Field.Label class={classes.formRowLabel}>On</Field.Label>
              <DateControl value={date} onChange={onDateChange} />
            </Field>
          ),
          false: () => (
            <Field id="schedule-interval" class={classes.formRow}>
              <Field.Label class={classes.formRowLabel}>Every</Field.Label>
              <Input
                type="number"
                min={1}
                max={365}
                value={interval}
                class={classes.control}
                onChange={wholeNumber(1, 365, onIntervalChange)}
              >
                <Input.End>{unit}</Input.End>
              </Input>
            </Field>
          ),
        })}
        {If(shown === "monthly", () => (
          <Field id="schedule-month-day" class={classes.formRow}>
            <Field.Label class={classes.formRowLabel}>On day</Field.Label>
            <Input
              type="number"
              min={1}
              max={31}
              value={monthDay}
              class={classes.control}
              onChange={wholeNumber(1, 31, onMonthDayChange)}
            >
              <Input.End>of the month</Input.End>
            </Input>
          </Field>
        ))}
        <Field id="schedule-time" class={classes.formRow}>
          <Field.Label class={classes.formRowLabel}>At</Field.Label>
          <TimePicker
            id="schedule-time"
            value={time}
            class={classes.control}
            onChange={onTimeChange}
          />
        </Field>
      </div>
      {If(shown === "weekly", () => (
        <ScheduleWeekdays weekdays={weekdays} onToggle={onToggleDay} />
      ))}
    </>
  );
}

/** "Repeat": Innate's segmented tabs pick the cadence, and each tab's panel holds its rows. */
export function ScheduleFrequencyFields(props: ScheduleFrequencyFieldsProps) {
  const { frequency, onFrequencyChange } = props;

  return (
    <SegmentedTabs
      id="schedule-frequency"
      value={frequency}
      class={classes.modePanel}
      onChange={onFrequencyChange}
    >
      <SegmentedTabs.List ariaLabel="Repeat cadence" class={classes.modes}>
        {For(FREQUENCIES, (option) => (
          <SegmentedTabs.Trigger value={option.value} class={classes.mode}>
            {option.label}
          </SegmentedTabs.Trigger>
        ))}
      </SegmentedTabs.List>
      {For(FREQUENCIES, (option) => (
        <SegmentedTabs.Content value={option.value} class={classes.modePanel}>
          <ScheduleRows {...props} shown={option.value} />
        </SegmentedTabs.Content>
      ))}
    </SegmentedTabs>
  );
}
