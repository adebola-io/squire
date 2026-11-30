import { If } from "retend";
import { Icon } from "squire-ui";

import { DeviceIcon } from "@/components/ui/DeviceIcon/DeviceIcon";

import { DeviceList } from "./DeviceList";
import { SshSetting } from "./SshSetting";
import type { DevicesModel, DevicesSnapshot } from "./useDevices";

import pageClasses from "../Providers.module.css";

interface DevicesContentProps {
  model: DevicesModel;
  data: DevicesSnapshot;
}

export function DevicesContent(props: DevicesContentProps) {
  const { model, data } = props;
  const { identity, devices, ssh, sessions } = data;
  const controlling = [...devices.controllers, ...devices.pendingPairings];
  const none = controlling.length === 0 && devices.targets.length === 0;
  const rows = {
    busy: model.busy,
    failed: model.failed,
    error: model.rowError,
    onRemove: model.remove,
    onEndSsh: model.endSsh,
  };
  const thisDevice = `This device is ${identity.name}.`;

  return (
    <>
      {If(none, () => (
        <div class={pageClasses.empty}>
          <span class={pageClasses.emptyIcon}>
            <Icon name="laptop" aria-hidden="true" />
          </span>
          <h2>No paired devices yet</h2>
          <p>
            Add a device to use another computer from this one, or to let one use this computer.
          </p>
        </div>
      ))}
      {If(devices.targets.length > 0, () => (
        <DeviceList
          id="devices-targets"
          heading="Controlled from here"
          hint="This device can use these."
          entries={devices.targets}
          sessions={[]}
          {...rows}
        />
      ))}
      {If(controlling.length > 0, () => (
        <DeviceList
          id="devices-controllers"
          heading="Can control this device"
          hint="These can use this device."
          entries={controlling}
          sessions={sessions}
          {...rows}
        />
      ))}
      <SshSetting settings={ssh} />
      <p class={pageClasses.footnote}>
        <DeviceIcon kind={identity.kind} />
        <span title={thisDevice}>{thisDevice}</span>
      </p>
    </>
  );
}
