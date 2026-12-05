import { Cell, For } from "retend";
import { Icon } from "squire-ui";

import { pluginIconUrl } from "@/platform/desktopClient";
import type { TriggerSpec } from "@/platform/desktopEvents";
import { LOCAL_DEVICE } from "@/platform/deviceScope";
import { useColorScheme } from "@/scopes/ColorSchemeScope";

import classes from "./Routines.module.css";

interface TriggerIconProps {
  trigger: TriggerSpec;
}

/** A plugin event shows its plugin's mark; a schedule a clock; an app launch the power mark. */
export function TriggerIcon(props: TriggerIconProps) {
  const { trigger } = props;
  const colorScheme = useColorScheme();

  if (trigger.kind === "event") {
    const { pluginId } = trigger.spec;
    const src = Cell.derived(() => pluginIconUrl(LOCAL_DEVICE, pluginId, colorScheme.get()));
    return <img src={src} alt="" class={classes.brandIcon} />;
  }
  const name = trigger.kind === "app_launch" ? "power" : "clock";
  return <Icon name={name} aria-hidden="true" />;
}

/** One mark per plugin, then one clock for any schedules, in the order the routine has them. */
function distinctMarks(triggers: TriggerSpec[]): TriggerSpec[] {
  const seen = new Set<string>();
  return triggers.filter((trigger) => {
    const mark = trigger.kind === "event" ? `event:${trigger.spec.pluginId}` : trigger.kind;
    const key = mark === "recurring" ? "at" : mark;
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

interface TriggerMarksProps {
  triggers: TriggerSpec[];
  /** An archived routine never fires, so it shows the archive mark instead of its triggers. */
  archived: boolean;
}

export function TriggerMarks(props: TriggerMarksProps) {
  const { triggers, archived } = props;
  if (archived) {
    return (
      <span aria-hidden="true" class={classes.triggerMarks}>
        <Icon name="archive" />
      </span>
    );
  }
  return (
    <span aria-hidden="true" class={classes.triggerMarks}>
      {For(distinctMarks(triggers), (trigger) => (
        <TriggerIcon trigger={trigger} />
      ))}
    </span>
  );
}
