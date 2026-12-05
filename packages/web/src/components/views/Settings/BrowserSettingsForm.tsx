import { Cell, For, If } from "retend";
import { Button, Select } from "squire-ui";

import { ErrorToast } from "@/components/ui/ErrorToast";
import type { BrowserSettingsResponse } from "@/platform/desktopClient";

import { SettingRow } from "./SettingRow";
import type { BrowserSettingsModel } from "./useBrowserSettings";

import browserClasses from "./BrowserSettings.module.css";
import deletion from "./DataDeletionSettings.module.css";
import classes from "./SettingsEditor.module.css";

interface FormProps {
  model: BrowserSettingsModel;
  settings: BrowserSettingsResponse;
}
export function BrowserSettingsForm(props: FormProps) {
  const { model, settings } = props;
  const available = settings.browsers.length > 0;
  // Prefer an unapplied browser selection to the saved selection.
  const selection = Cell.derived(() => model.choice.get() ?? settings.selected);
  const browserDisabled = Cell.derived(() => model.busy.get() || !available);
  const openDisabled = Cell.derived(() => model.busy.get() || !settings.graphical || !available);
  let openHint =
    "This host has no graphical session. Browser tasks run headlessly; opening a window is unavailable.";
  if (settings.graphical) {
    openHint = "Open the browser to sign in or complete website verification.";
  }
  const chooseBrowser = (executable: string) => {
    model.choose(executable, settings);
  };
  return (
    <form aria-busy={model.busy} class={classes.form}>
      <div class={classes.groupFields}>
        <SettingRow
          label="Browser application"
          labelFor="browser-application"
          hint="Choose an installed browser. Changing it clears saved website data after confirmation."
        >
          <Select
            id="browser-application"
            value={selection}
            disabled={browserDisabled}
            placeholder="No compatible browser installed"
            onPointerDown={(event) =>
              model.rememberSelectTrigger(event.currentTarget as HTMLElement)
            }
            onFocus={(event) => model.rememberSelectTrigger(event.currentTarget as HTMLElement)}
            onChange={chooseBrowser}
          >
            {For(
              settings.browsers,
              (browser) => (
                <Select.Option value={browser.executable}>{browser.label}</Select.Option>
              ),
              { key: "executable" },
            )}
          </Select>
          {If(!available, () => {
            return (
              <>
                <p class={classes.notice}>Install Chrome, Edge, Brave or Chromium, then retry.</p>
                <Button variant="outline" disabled={model.busy} onClick={model.redetect}>
                  Retry
                </Button>
              </>
            );
          })}
        </SettingRow>
        <SettingRow label="Managed browser" hint={openHint}>
          <Button
            disabled={openDisabled}
            class={[classes.saveButton, browserClasses.action]}
            onClick={model.openBrowser}
          >
            Open Browser
          </Button>
        </SettingRow>
        <SettingRow
          label="Saved website data"
          hint="Clear saved website logins and site state in the shared browser."
        >
          <Button
            variant="outline"
            disabled={model.busy}
            class={[deletion.trigger, classes.saveButton, browserClasses.action]}
            onClick={model.reset}
          >
            Reset browser data
          </Button>
        </SettingRow>
      </div>
      {If(model.success, (message) => {
        return (
          <p role="status" class={classes.success}>
            {message}
          </p>
        );
      })}
      <ErrorToast error={model.error} />
    </form>
  );
}
