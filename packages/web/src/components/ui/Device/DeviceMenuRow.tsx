import { Menu } from "innate-ui";
import { Cell, If } from "retend";
import { Icon } from "squire-ui";

import { DeviceIcon } from "@/components/ui/DeviceIcon/DeviceIcon";
import { OptionsMenuItem, OptionsMenuText } from "@/components/ui/OptionsMenu";
import { LOCAL_DEVICE, type DeviceId } from "@/platform/deviceScope";
import type { DeviceChoice } from "@/scopes/DevicesScope";

import classes from "./Device.module.css";

/** What a row says to screen readers, since the dot that shows reachability is decoration. */
const rowLabel = (choice: DeviceChoice) =>
  `${choice.name}, ${choice.online ? "online" : "offline"}`;

/** The row's tooltip: its name, and why it cannot be chosen when it is offline. */
const rowTitle = (choice: DeviceChoice) =>
  choice.offline ? `${choice.name} is offline` : choice.name;

interface DeviceMenuRowProps {
  choice: DeviceChoice;
  /** Draw a dot on reachable computers. Only the composer's menu asks for it. */
  showPresence: boolean;
  /** The computer the picker is set to. */
  value: Cell<DeviceId>;
  onChoose: (choice: DeviceChoice) => void;
}

/** One computer in a picker's menu: its mark, its name, a dot when it can be reached, and a check
 * on the chosen one. An offline computer stays listed and cannot be chosen. */
export function DeviceMenuRow(props: DeviceMenuRowProps) {
  const { choice, value, onChoose, showPresence } = props;
  const selected = Cell.derived(() => choice.id === value.get());
  // This computer is always reachable, so only the others carry a dot.
  const reachable = showPresence && choice.id !== LOCAL_DEVICE && choice.online;

  return (
    <OptionsMenuItem
      textValue={choice.name}
      title={rowTitle(choice)}
      aria-label={rowLabel(choice)}
      disabled={choice.offline}
      data-offline={choice.offline}
      class={classes.menuRow}
      onClick={() => onChoose(choice)}
    >
      <Menu.Item.Start>
        <DeviceIcon kind={choice.kind} />
      </Menu.Item.Start>
      <OptionsMenuText name={choice.name} />
      <Menu.Item.End>
        {If(reachable, () => (
          <span aria-hidden="true" class={classes.menuDot} />
        ))}
        {If(selected, () => (
          <Icon name="checkmark" aria-hidden="true" />
        ))}
      </Menu.Item.End>
    </OptionsMenuItem>
  );
}
