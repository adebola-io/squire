import { Cell, If } from "retend";

import { setSshEnabled, type SshSettings } from "@/platform/desktopClient";

import { InstantSwitch } from "../InstantSwitch";

import pageClasses from "../Providers.module.css";
import classes from "./Devices.module.css";

interface SshSettingProps {
  settings: SshSettings;
}

/** Whether devices that can control this one may open SSH here. Open sessions show on their device's row. */
export function SshSetting(props: SshSettingProps) {
  const { settings } = props;
  // Saving sends a `remote` event, which reloads the devices and so this value.
  const on = Cell.derived(() => settings.enabled);
  return If(settings.supported, () => (
    <section aria-labelledby="devices-ssh" class={classes.setting}>
      <header class={pageClasses.sectionHeader}>
        <h2 id="devices-ssh">SSH</h2>
        <p>Devices that can control this one may open a shell here, with full access to it.</p>
      </header>
      <InstantSwitch
        compact
        label="Allow SSH from devices that can control this one"
        on={on}
        save={setSshEnabled}
      />
    </section>
  ));
}
