import { Cell, If } from "retend";
import { useCurrentRoute } from "retend/router";

import { DevicePicker } from "@/components/ui/Device/DevicePicker";
import type { DeviceId } from "@/platform/deviceScope";
import { useDevices } from "@/scopes/DevicesScope";

import classes from "./Settings.module.css";

/** Account and Devices are always this computer's, and Routines lists every computer's routines
 * together, so none of them offers a choice of computer here. */
const NO_DEVICE_CHOICE = new Set(["account", "devices", "routines"]);

const sectionOf = (path: string) =>
  path === "/settings" ? "general" : path.slice("/settings/".length).split("/")[0];

interface SettingsDeviceSwitcherProps {
  /** The computer the sections are for, written to the route. */
  device: Cell<DeviceId>;
  onDeviceChange: (device: DeviceId) => void;
}

/**
 * Which computer's settings these are, in the pane's top-right corner: a dot that says whether it
 * can be reached, its name, and the menu of the others. Shown only where there is a choice to
 * make, so a single computer, Account, Devices and Routines show nothing here.
 */
export function SettingsDeviceSwitcher(props: SettingsDeviceSwitcherProps) {
  const { device, onDeviceChange } = props;
  const route = useCurrentRoute();
  const { multiple } = useDevices();
  const shown = Cell.derived(
    () => multiple.get() && !NO_DEVICE_CHOICE.has(sectionOf(route.get().path)),
  );

  return If(shown, () => (
    <div class={classes.deviceCorner}>
      <DevicePicker
        value={device}
        label="Settings for"
        caretClass={classes.deviceCornerCaret}
        mark="icon"
        align="end"
        class={classes.deviceCornerTrigger}
        onChange={onDeviceChange}
      />
    </div>
  ));
}
