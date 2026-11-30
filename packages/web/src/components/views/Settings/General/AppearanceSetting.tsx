import { Select } from "squire-ui";

import { SettingRow } from "@/components/views/Settings/SettingRow";
import { useAppearancePreference } from "@/scopes/ColorSchemeScope";

import classes from "./General.module.css";

/** Apply appearance changes immediately. */
export function AppearanceSetting() {
  const { preference, setPreference } = useAppearancePreference();
  const change = (value: "system" | "light" | "dark") => {
    setPreference(value);
  };

  return (
    <SettingRow
      label="Appearance"
      labelFor="squire-appearance"
      hint="Follow your device or choose a theme."
    >
      <div class={classes.selectControl}>
        <Select<"system" | "light" | "dark">
          id="squire-appearance"
          value={preference}
          onChange={change}
        >
          <Select.Option value="system">System</Select.Option>
          <Select.Option value="light">Light</Select.Option>
          <Select.Option value="dark">Dark</Select.Option>
        </Select>
      </div>
    </SettingRow>
  );
}
