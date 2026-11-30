import { Checkbox } from "innate-ui";
import { Cell, For } from "retend";

import { DeviceIcon } from "@/components/ui/DeviceIcon/DeviceIcon";
import type { DeviceId } from "@/platform/deviceScope";
import { useDevices, type DeviceChoice } from "@/scopes/DevicesScope";

import classes from "./Device.module.css";

/** A row is kept only while its computer's state is unchanged; going online or offline, or being
 * paired, draws it again, since its availability is fixed when it is drawn. */
const rowKey = (choice: DeviceChoice) => `${choice.id}|${choice.online}|${choice.unpaired}`;

/** The row's tooltip: its name, and why it cannot be checked when it is offline. */
const rowTitle = (choice: DeviceChoice) =>
  choice.offline ? `${choice.name} is offline` : choice.name;

interface DeviceCheckRowProps {
  choice: DeviceChoice;
  /** The computers checked so far. */
  selected: Cell<DeviceId[]>;
  onToggle: (id: DeviceId, checked: boolean) => void;
}

/** One computer in the checklist. */
function DeviceCheckRow(props: DeviceCheckRowProps) {
  const { choice, selected, onToggle } = props;
  const checked = Cell.derived(() => selected.get().includes(choice.id));

  return (
    <li class={classes.checkRow}>
      <Checkbox
        value={checked}
        disabled={choice.offline}
        title={rowTitle(choice)}
        onChange={(next) => onToggle(choice.id, next)}
      >
        <span class={classes.checkName}>
          <DeviceIcon kind={choice.kind} />
          {choice.name}
        </span>
      </Checkbox>
    </li>
  );
}

interface DeviceChecklistProps {
  /** The computers checked so far. */
  selected: Cell<DeviceId[]>;
  onSelectedChange: (next: DeviceId[]) => void;
}

/** Chooses several computers at once: this one, and the paired ones. */
export function DeviceChecklist(props: DeviceChecklistProps) {
  const { selected, onSelectedChange } = props;
  const { choices } = useDevices();
  // This computer and the paired ones. One that is not paired yet is set up in Settings.
  const offered = Cell.derived(() => choices.get().filter((choice) => !choice.unpaired));
  const toggle = (id: DeviceId, checked: boolean) => {
    const current = selected.get();
    onSelectedChange(checked ? [...current, id] : current.filter((entry) => entry !== id));
  };

  return (
    <ul class={classes.checklist}>
      {For(
        offered,
        (choice) => (
          <DeviceCheckRow choice={choice} selected={selected} onToggle={toggle} />
        ),
        { key: rowKey },
      )}
    </ul>
  );
}
