import { Await, Cell, For, If, Switch } from "retend";
import { useCurrentRoute } from "retend/router";

import { LoadingState } from "@/components/ui/LoadingState";
import { PendingPage } from "@/components/ui/PendingPage";
import { Routines } from "@/components/views/Routines/Routines";
import { Workspaces } from "@/components/views/Workspaces/Workspaces";
import { getDesktopSettings } from "@/platform/desktopClient";
import type { DesktopSettingsResponse } from "@/platform/desktopClient";
import type { DeviceId } from "@/platform/deviceScope";
import { usePageSwitch } from "@/utils/pageSwitch";

import { Account } from "./Account/Account";
import { Devices } from "./Devices/Devices";
import { General } from "./General/General";
import { Personalization } from "./Personalization/Personalization";
import { Providers } from "./Providers";
import { useDeviceFailure, useSettingsDevice } from "./settingsDevice";
import { SettingsDeviceSwitcher } from "./SettingsDeviceSwitcher";
import { SettingsEditor } from "./SettingsEditor";
import { SettingsProvider } from "./SettingsScope";

function sectionKey(path: string) {
  return path === "/settings" ? "general" : path.slice("/settings/".length).split("/")[0];
}

const EDITOR_SECTIONS = new Set(["privacy", "advanced"]);

/** Persisted settings together with the computer they were read from. */
interface LoadedSettings {
  device: DeviceId;
  response: DesktopSettingsResponse;
}

/** Retain the selected settings page while the next section's data becomes ready. */
export function Settings() {
  const route = useCurrentRoute();
  const device = useSettingsDevice();
  const failure = useDeviceFailure(device);
  // Fetch the chosen computer's settings once per Settings visit. A successful save updates the
  // same snapshot.
  const latest = Cell.source<LoadedSettings | null>(null);
  const key = Cell.derived(() => sectionKey(route.get().path));
  const settings = Cell.derivedAsync(async (get) => {
    const target = get(device);
    const response = await getDesktopSettings(target);
    latest.set({ device: target, response });
    return response;
  });
  const { pageKey, switching } = usePageSwitch(key, async (get) => {
    if (EDITOR_SECTIONS.has(get(key))) {
      await get(settings);
      const error = get(settings.error);
      if (error !== null) throw error;
    }
  });
  const loadError = Cell.derived(() => {
    const cause = settings.error.get() ?? pageKey.error.get();
    return cause === null ? null : failure(cause);
  });
  const retry = () => {
    settings.revalidate();
    pageKey.revalidate();
  };
  const editor = (kind: "privacy" | "advanced") => {
    // Another computer's saved values would seed this form with the wrong ones, so a form is
    // built only from the chosen computer's own read, and a switch starts it again.
    const shown = Cell.derived(() => {
      const current = latest.get();
      if (current === null || current.device !== device.get()) return [];
      return [{ key: current.device, response: current.response }];
    });
    const waiting = Cell.derived(() => shown.get().length === 0);
    return (
      <>
        {If(waiting, () => (
          <LoadingState screen label="Loading settings…" error={loadError} onRetry={retry} />
        ))}
        {For(
          shown,
          ({ response }) => (
            <SettingsEditor
              kind={kind}
              initial={response}
              onUpdated={(next) => latest.set({ device: device.peek(), response: next })}
            />
          ),
          { key: "key" },
        )}
      </>
    );
  };

  return (
    <SettingsProvider device={device}>
      <SettingsDeviceSwitcher device={device} onDeviceChange={(next) => device.set(next)} />
      <Await
        fallback={
          <LoadingState screen label="Loading settings…" error={loadError} onRetry={retry} />
        }
      >
        <PendingPage switching={switching}>
          {Switch(pageKey, {
            general: General,
            personalization: Personalization,
            account: Account,
            providers: Providers,
            workspaces: Workspaces,
            routines: Routines,
            devices: Devices,
            privacy: () => editor("privacy"),
            advanced: () => editor("advanced"),
          })}
        </PendingPage>
      </Await>
    </SettingsProvider>
  );
}
