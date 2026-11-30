import { Cell, For } from "retend";
import { Icon } from "squire-ui";

import { AppLink } from "@/components/ui/AppLink";
import { SidebarItem } from "@/components/ui/Sidebar/SidebarItem";

import { settingsPath, useSettingsDevice } from "./settingsDevice";
import { SETTINGS_SECTIONS } from "./SettingsSections";

import classes from "./Settings.module.css";
import sidebarClasses from "@/components/ui/Sidebar/Sidebar.module.css";

/** Replace chat history with Settings navigation on settings routes. The computer the sections
 * are for is chosen in the pane's corner (`SettingsDeviceSwitcher`). */
export function SettingsSidebar() {
  const device = useSettingsDevice();
  // Section links name the chosen computer, so moving between sections keeps it.
  const sections = Cell.derived(() => {
    const target = device.get();
    return SETTINGS_SECTIONS.map((section) => ({
      ...section,
      path: settingsPath(section.path, target),
    }));
  });

  return (
    <div class={classes.settingsSidebar}>
      <AppLink href="/" title="Back to Squire" class={classes.sidebarHeading}>
        <Icon name="caret" aria-hidden="true" class={classes.sidebarHeadingIcon} />
        <h2 class={classes.sidebarHeadingText}>Settings</h2>
      </AppLink>
      <div class={sidebarClasses.sidebarNav}>
        {For(
          sections,
          ({ name, icon, path, exact }) => (
            <SidebarItem name={name} icon={icon} path={path} exact={exact} />
          ),
          { key: "path" },
        )}
      </div>
    </div>
  );
}
