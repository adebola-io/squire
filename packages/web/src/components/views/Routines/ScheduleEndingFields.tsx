import { Cell } from "retend";
import { Input, Radio } from "squire-ui";

import { DateControl } from "./ScheduleControls";
import { wholeNumber } from "./ScheduleFrequencyFields";
import type { ScheduleEnding } from "./scheduleUtils";

import classes from "./Routines.module.css";

interface ScheduleEndingFieldsProps {
  ending: Cell<ScheduleEnding>;
  endDate: Cell<string>;
  endCount: Cell<number>;
  onEndingChange: (next: ScheduleEnding) => void;
  onEndDateChange: (next: string) => void;
  onEndCountChange: (next: number) => void;
}

/** "Ending": a radio per way to stop, each with its value beside it, editable once chosen. */
export function ScheduleEndingFields(props: ScheduleEndingFieldsProps) {
  const { ending, endDate, endCount, onEndingChange, onEndDateChange, onEndCountChange } = props;
  const dateDisabled = Cell.derived(() => ending.get() !== "on_date");
  const countDisabled = Cell.derived(() => ending.get() !== "after_count");
  const countUnit = Cell.derived(() => (endCount.get() === 1 ? "run" : "runs"));

  return (
    <section aria-labelledby="schedule-ending-heading" class={classes.stepSection}>
      <h2 id="schedule-ending-heading" class={classes.sectionHeading}>
        Ending
      </h2>
      <Radio<ScheduleEnding>
        name="schedule-ending"
        value={ending}
        ariaLabelledBy="schedule-ending-heading"
        class={classes.formRows}
        onChange={onEndingChange}
      >
        <div class={classes.endRow}>
          <Radio.Item value="never">Never</Radio.Item>
        </div>
        <div class={classes.endRow}>
          <Radio.Item value="on_date">On date</Radio.Item>
          <DateControl
            label="End date"
            value={endDate}
            disabled={dateDisabled}
            onChange={onEndDateChange}
          />
        </div>
        <div class={classes.endRow}>
          <Radio.Item value="after_count">After</Radio.Item>
          <Input
            type="number"
            min={1}
            max={999}
            value={endCount}
            disabled={countDisabled}
            aria-label="Number of runs"
            class={classes.control}
            onChange={wholeNumber(1, 999, onEndCountChange)}
          >
            <Input.End>{countUnit}</Input.End>
          </Input>
        </div>
      </Radio>
    </section>
  );
}
