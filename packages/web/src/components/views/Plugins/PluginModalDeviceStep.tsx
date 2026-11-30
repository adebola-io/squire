import type { Cell } from "retend";
import { ModalHeading } from "squire-ui";

import { DeviceChecklist } from "@/components/ui/Device/DeviceChecklist";
import type { DeviceId } from "@/platform/deviceScope";

interface PluginModalDeviceStepProps {
  /** The computers the packages will be installed on. */
  targets: Cell<DeviceId[]>;
  onTargetsChange: (next: DeviceId[]) => void;
}

/** The first step of a ZIP import: which computers get these Plugins. */
export function PluginModalDeviceStep(props: PluginModalDeviceStepProps) {
  const { targets, onTargetsChange } = props;
  return (
    <>
      <ModalHeading
        title="Install on"
        subtitle="Choose the computers that should get these Plugins."
      />
      <DeviceChecklist selected={targets} onSelectedChange={onTargetsChange} />
    </>
  );
}
