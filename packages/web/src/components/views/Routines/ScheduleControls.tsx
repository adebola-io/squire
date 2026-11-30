import { DatePicker } from "innate-ui";
import { Cell } from "retend";

import { parseDateInputValue, toDateInputValue } from "./scheduleUtils";

import classes from "./Routines.module.css";

interface DateControlProps {
  /** Names the picker when no field label does. */
  label?: string;
  /** The day, as the `YYYY-MM-DD` a schedule stores. */
  value: Cell<string>;
  disabled?: Cell<boolean>;
  onChange: (value: string) => void;
}

/** Innate's date picker over a schedule's stored day. */
export function DateControl(props: DateControlProps) {
  const { label, value, disabled, onChange } = props;
  const date = Cell.derived(() => parseDateInputValue(value.get()));

  const handleChange = (next: Date | null) => {
    if (next) onChange(toDateInputValue(next));
  };

  return (
    <DatePicker
      value={date}
      disabled={disabled}
      weekStartsOn={1}
      aria-label={label}
      class={classes.control}
      onChange={handleChange}
    />
  );
}
