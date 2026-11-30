import { Cell, createScope, useScopeContext, type AsyncCell } from "retend";
import type { JSX } from "retend/jsx-runtime";

import { getAgentProviders, type DesktopProviders } from "@/platform/desktopClient";
import type { DeviceId } from "@/platform/deviceScope";
import { useChat } from "@/scopes/ChatScope";
import { onEventFrom } from "@/scopes/DesktopEventsScope";

import { useDeviceFailure } from "./settingsDevice";

interface SettingsState {
  /** The computer every section here reads and writes, as chosen by `?device`. */
  device: Cell<DeviceId>;
  /** Its providers, read again when the computer or a provider changes. */
  providers: AsyncCell<DesktopProviders>;
  /** Reload them after a provider changes. */
  refreshProviders: () => void;
  /** Failure text for a request to it. */
  failure: (cause: unknown) => string;
}

const SettingsScope = createScope<SettingsState>("Settings");

interface SettingsProviderProps {
  device: Cell<DeviceId>;
  children: JSX.Children;
}

/** Shares the section's computer and its providers with the pages that act on it. */
export function SettingsProvider(props: SettingsProviderProps) {
  const { device, children } = props;
  const chat = useChat();
  const revision = Cell.source(0);
  const providers = Cell.derivedAsync(async (get, signal) => {
    get(revision);
    return await getAgentProviders(get(device), signal);
  });
  const refreshProviders = () => {
    revision.set(revision.get() + 1);
    // Chat may be showing another computer, whose list this change does not touch; that read is
    // cheap, and skipping it would leave the composer stale for the computer that did change.
    chat.refreshProviders();
  };
  onEventFrom(device, "acp.changed", () => {
    revision.set(revision.peek() + 1);
  });

  const value = { device, providers, refreshProviders, failure: useDeviceFailure(device) };

  return <SettingsScope.Provider value={value}>{children}</SettingsScope.Provider>;
}

export function useSettings() {
  return useScopeContext(SettingsScope);
}
