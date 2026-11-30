import { Await, If } from "retend";

import { LoadingState } from "@/components/ui/LoadingState";
import { BrowserSettingsProvider } from "@/scopes/BrowserSettingsScope";

import { BrowserConfirmation } from "./BrowserConfirmation";
import { BrowserSettingsForm } from "./BrowserSettingsForm";
import { useSettings } from "./SettingsScope";
import { useBrowserSettings } from "./useBrowserSettings";

import classes from "./SettingsEditor.module.css";

/** The Browser section for the chosen computer, which keeps its own settings. */
export function BrowserSettings() {
  const { device } = useSettings();
  return (
    <BrowserSettingsProvider device={device}>
      <BrowserSection />
    </BrowserSettingsProvider>
  );
}

function BrowserSection() {
  const model = useBrowserSettings();
  // Show loading or retry feedback until the first successful read.
  const unavailable = () => {
    return (
      <LoadingState
        region
        label="Loading browser settings…"
        error={model.loadError}
        onRetry={model.redetect}
      />
    );
  };
  return (
    <section aria-label="Browser" class={classes.group}>
      <h2 class={classes.groupHeading}>Browser</h2>
      <p class={classes.subtitle}>Website logins are saved in Squire’s managed browser.</p>
      <Await fallback={unavailable()}>
        {If(model.settings, {
          true: (settings) => {
            return <BrowserSettingsForm model={model} settings={settings} />;
          },
          false: unavailable,
        })}
      </Await>
      {If(model.open, () => {
        return <BrowserConfirmation model={model} />;
      })}
    </section>
  );
}
