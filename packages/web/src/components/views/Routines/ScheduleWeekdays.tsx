import { Cell, For } from "retend";
import { Button } from "squire-ui";

import { WEEKDAY_OPTIONS, type WeekdayCode, type WeekdayOption } from "./scheduleUtils";

import classes from "./Routines.module.css";

interface WeekdayButtonProps {
  option: WeekdayOption;
  weekdays: Cell<WeekdayCode[]>;
  onToggle: (code: WeekdayCode) => void;
}

function WeekdayButton(props: WeekdayButtonProps) {
  const { option, weekdays, onToggle } = props;
  const pressed = Cell.derived(() => weekdays.get().includes(option.code));
  const handleToggle = () => onToggle(option.code);

  return (
    <Button
      variant="ghost"
      aria-pressed={pressed}
      aria-label={option.full}
      class={classes.day}
      onClick={handleToggle}
    >
      {option.short}
    </Button>
  );
}

interface ScheduleWeekdaysProps {
  weekdays: Cell<WeekdayCode[]>;
  onToggle: (code: WeekdayCode) => void;
}

/** "Days": seven pressed-state buttons, at least one of which stays on. */
export function ScheduleWeekdays(props: ScheduleWeekdaysProps) {
  const { weekdays, onToggle } = props;

  return (
    <div class={classes.fgroup}>
      <span id="schedule-days-heading" class={classes.sectionHeading}>
        Days
      </span>
      <div role="group" aria-labelledby="schedule-days-heading" class={classes.days}>
        {For(WEEKDAY_OPTIONS, (option) => (
          <WeekdayButton option={option} weekdays={weekdays} onToggle={onToggle} />
        ))}
      </div>
    </div>
  );
}
