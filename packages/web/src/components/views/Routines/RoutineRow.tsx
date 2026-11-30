import { Cell, If } from "retend";
import { Icon } from "squire-ui";

import { LOCAL_DEVICE } from "@/platform/deviceScope";
import { useDevices } from "@/scopes/DevicesScope";
import { useRoutines, type RoutineItem } from "@/scopes/RoutinesScope";

import { triggersSummary } from "./routineModel";
import { TriggerMarks } from "./TriggerIcon";

import classes from "./Routines.module.css";

interface RoutineRowProps {
  item: RoutineItem;
}

/**
 * One routine on the Routines page: its name, with a tag only for a state the person should
 * notice, and under it its trigger marks and what fires it.
 * Clicking opens the routine sheet.
 */
export function RoutineRow(props: RoutineRowProps) {
  const { item } = props;
  const { routine, device } = item;
  const { openEdit } = useRoutines();
  const { choices } = useDevices();

  const summary = triggersSummary(routine);
  const isArchived = routine.state === "archived";
  const isPaused = routine.state === "paused";
  const needsAttention = routine.needsAttention;
  const isRemote = device !== LOCAL_DEVICE;
  const remoteName = Cell.derived(
    () => choices.get().find((choice) => choice.id === device)?.name ?? "Remote",
  );

  const handleOpen = () => openEdit(device, routine);

  return (
    <li class={classes.rowItem}>
      <button type="button" class={classes.rowButton} onClick={handleOpen}>
        <span class={classes.rowText}>
          <span class={classes.rowNameRow}>
            <span title={routine.name} class={classes.rowName}>
              {routine.name}
            </span>
            {If(needsAttention, () => (
              <span data-tone="attention" class={classes.rowTag}>
                <Icon name="alert" aria-hidden="true" />
                <span>Needs attention</span>
              </span>
            ))}
            {If(isPaused, () => (
              <span class={classes.rowTag}>Paused</span>
            ))}
            {If(isRemote, () => (
              <span class={classes.rowTag}>
                <Icon name="cloud" aria-hidden="true" />
                <span>{remoteName}</span>
              </span>
            ))}
          </span>
          <span class={classes.rowTriggers}>
            <TriggerMarks triggers={routine.triggers} archived={isArchived} />
            <span title={summary} class={classes.rowSummary}>
              {summary}
            </span>
          </span>
        </span>
      </button>
    </li>
  );
}
