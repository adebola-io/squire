import { Cell, For, If } from "retend";

import { DeviceIcon } from "@/components/ui/DeviceIcon/DeviceIcon";
import { LOCAL_DEVICE, type DeviceId } from "@/platform/deviceScope";
import { useDevices, type DeviceChoice } from "@/scopes/DevicesScope";

import classes from "./Device.module.css";

/** Marks drawn before the rest are counted instead. */
const MAX_MARKS = 3;

interface DeviceMark {
  id: DeviceId;
  name: string;
  kind: string | null;
}

/** A computer's mark and name; one the list has not reached yet is still named honestly. */
const describe = (choices: DeviceChoice[], id: DeviceId): DeviceMark => {
  const choice = choices.find((entry) => entry.id === id);
  if (choice) return { id, name: choice.name, kind: choice.kind };
  return { id, name: id === LOCAL_DEVICE ? "This computer" : "another computer", kind: null };
};

interface DeviceMarksProps {
  /** The computers to mark, in the order they matter. */
  devices: Cell<DeviceId[]>;
  /** A short state to add after a computer's name in the tooltip, such as "update available". */
  notes?: Cell<Map<DeviceId, string>>;
}

/** The computers something is on: up to three, then how many more.
 *
 * The names are in the tooltip, which is all a phone can show of a crowded mark.
 */
export function DeviceMarks(props: DeviceMarksProps) {
  const { devices, notes } = props;
  const { choices } = useDevices();
  const marks = Cell.derived(() => devices.get().map((id) => describe(choices.get(), id)));
  const shown = Cell.derived(() => marks.get().slice(0, MAX_MARKS));
  const extra = Cell.derived(() => Math.max(0, marks.get().length - MAX_MARKS));
  const more = Cell.derived(() => extra.get() > 0);
  const names = Cell.derived(() => {
    const noted = notes?.get();
    return marks
      .get()
      .map((mark) => {
        const note = noted?.get(mark.id);
        return note ? `${mark.name}, ${note}` : mark.name;
      })
      .join(", ");
  });

  return (
    <span title={names} aria-label={names} class={classes.marks}>
      {For(
        shown,
        (mark) => (
          <DeviceIcon kind={mark.kind} />
        ),
        { key: (mark) => `${mark.id}|${mark.kind}` },
      )}
      {If(more, () => (
        <span class={classes.markMore}>+{extra}</span>
      ))}
    </span>
  );
}
