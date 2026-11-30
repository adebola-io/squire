import { Cell, For, If } from "retend";
import { Button, Icon } from "squire-ui";

import type { SheetTrigger } from "@/scopes/RoutinesScope";

import { IconButton } from "./RoutineParts";
import { TriggerIcon } from "./TriggerIcon";

import classes from "./Routines.module.css";

interface RoutineSheetTriggersProps {
  triggers: Cell<SheetTrigger[]>;
  error: Cell<string | null>;
  onAddSchedule: () => void;
  onAddEvent: () => void;
  onEditTrigger: (index: number) => void;
  onRemoveTrigger: (key: string) => void;
}

/** Triggers section inside the routine sheet: editable & removable trigger list plus add buttons. */
export function RoutineSheetTriggers(props: RoutineSheetTriggersProps) {
  const { triggers, error, onAddSchedule, onAddEvent, onEditTrigger, onRemoveTrigger } = props;
  const hasTriggers = Cell.derived(() => triggers.get().length > 0);

  return (
    <fieldset class={classes.fgroup}>
      <legend class={classes.flabel}>Triggers</legend>
      {If(error, (message) => (
        <p role="alert" class={classes.ferror}>
          <Icon name="alert" aria-hidden="true" />
          <span>{message}</span>
        </p>
      ))}
      {If(hasTriggers, () => (
        <ul class={classes.triggerList}>
          {For(
            triggers,
            (item, index) => {
              const editable = item.input.kind !== "app_launch";
              const handleEdit = () => onEditTrigger(index.peek());
              const handleRemove = () => onRemoveTrigger(item.key);
              return (
                <li class={classes.triggerRow}>
                  <Button
                    variant="ghost"
                    disabled={!editable}
                    title={item.summary}
                    class={classes.triggerEdit}
                    onClick={handleEdit}
                  >
                    <TriggerIcon trigger={item.input} />
                    <span class={classes.ellipsis}>{item.summary}</span>
                  </Button>
                  <IconButton
                    icon="trash"
                    label={`Remove trigger: ${item.summary}`}
                    onClick={handleRemove}
                  />
                </li>
              );
            },
            { key: "key" },
          )}
        </ul>
      ))}
      <div class={classes.addTriggers}>
        <Button variant="outline" class={classes.actionButton} onClick={onAddSchedule}>
          <Icon name="clock" aria-hidden="true" />
          <span>Add schedule</span>
        </Button>
        <Button variant="outline" class={classes.actionButton} onClick={onAddEvent}>
          <Icon name="bolt" aria-hidden="true" />
          <span>Add plugin event</span>
        </Button>
      </div>
    </fieldset>
  );
}
