import { Cell, If } from "retend";
import { Icon } from "squire-ui";

import { LOCAL_DEVICE, type DeviceId } from "@/platform/deviceScope";
import { useDevices } from "@/scopes/DevicesScope";

import classes from "./Device.module.css";

interface RemoteMarkProps {
  /** The computer the row lives on. */
  device: DeviceId;
}

/** The cloud that marks something on another computer, titled with that computer's name. */
export function RemoteMark(props: RemoteMarkProps) {
  const { device } = props;
  const { choices } = useDevices();
  const name = Cell.derived(
    () => choices.get().find((entry) => entry.id === device)?.name ?? "another computer",
  );
  const title = Cell.derived(() => `On ${name.get()}`);

  return If(device !== LOCAL_DEVICE, () => (
    <span title={title} aria-label={title} class={classes.remote}>
      <Icon name="cloud" aria-hidden="true" class={classes.remoteIcon} />
    </span>
  ));
}
