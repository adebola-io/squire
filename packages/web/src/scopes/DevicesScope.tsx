import { Cell, createScope, onSetup, useScopeContext } from "retend";
import type { JSX } from "retend/jsx-runtime";

import {
  getAccountDevices,
  getPairingIdentity,
  getThisDeviceStatus,
} from "@/platform/desktopClient";
import { LOCAL_DEVICE } from "@/platform/deviceScope";
import { onDesktopEvent } from "@/scopes/DesktopEventsScope";
import { useWindowReturn } from "@/utils/hooks";
import { debounce, errorMessage } from "@/utils/misc";

/** One computer the switcher can offer. */
export interface DeviceChoice {
  /** `LOCAL_DEVICE` for this computer. */
  id: string;
  name: string;
  kind: string | null;
  /** Connected to Squire's relay right now. */
  online: boolean;
  /** Paired but not connected, so it cannot be opened right now. */
  offline: boolean;
  /** On the account but not paired with this computer: pairing happens in Settings. */
  unpaired: boolean;
}

interface DevicesState {
  /** This computer first, then the account's other computers. Kept while a refresh runs. */
  choices: Cell<DeviceChoice[]>;
  /**
   * Whether another computer is paired with this one. Until then there is nothing to choose
   * between, so device menus, marks, and names stay hidden.
   */
  multiple: Cell<boolean>;
  /**
   * True once the first read has landed, and true from then on. Hold a control's place with a
   * skeleton until then, so it never draws a computer it is about to rename.
   */
  loaded: Cell<boolean>;
  /** Why the account's computers could not be listed, when no earlier list is available. */
  error: Cell<string | null>;
  /** Reads the list again, keeping the current one on screen meanwhile. */
  refresh: () => void;
}

const DevicesScope = createScope<DevicesState>("Devices");

interface DevicesProviderProps {
  children: JSX.Children;
}

const FOCUS_REFRESH_THROTTLE_MS = 30_000;

function sameChoices(left: DeviceChoice[], right: DeviceChoice[]): boolean {
  if (left.length !== right.length) return false;
  for (let index = 0; index < left.length; index += 1) {
    const a = left[index];
    const b = right[index];
    if (
      a.id !== b.id ||
      a.name !== b.name ||
      a.kind !== b.kind ||
      a.online !== b.online ||
      a.offline !== b.offline ||
      a.unpaired !== b.unpaired
    ) {
      return false;
    }
  }
  return true;
}

/** The account's computers, read once at startup and again when they can have changed. */
export function DevicesProvider(props: DevicesProviderProps) {
  const { children } = props;
  const choices = Cell.source<DeviceChoice[]>([]);
  const loaded = Cell.source(false);
  const error = Cell.source<string | null>(null);
  const multiple = Cell.derived(
    () => choices.get().filter((choice) => !choice.unpaired).length > 1,
  );
  let latest = 0;
  let lastLoadedAt = 0;

  const load = async () => {
    const run = ++latest;
    try {
      const [status, identity] = await Promise.all([getThisDeviceStatus(), getPairingIdentity()]);
      const here: DeviceChoice = {
        id: LOCAL_DEVICE,
        name: status.deviceName || "This device",
        kind: identity.kind ?? null,
        online: true,
        offline: false,
        unpaired: false,
      };
      let others: DeviceChoice[] = [];
      let failure: string | null = null;
      try {
        const { devices } = await getAccountDevices();
        others = devices
          .filter((device) => device.id !== status.deviceId)
          .map((device) => ({
            id: device.id,
            name: device.name,
            kind: device.kind ?? null,
            online: device.online,
            offline: device.paired && !device.online,
            unpaired: !device.paired,
          }));
      } catch (cause) {
        failure = errorMessage(cause);
      }
      if (run !== latest) return;
      // A failed refresh keeps the computers already shown rather than emptying the menu.
      if (failure !== null && loaded.get()) return;
      const next = [here, ...others];
      Cell.batch(() => {
        if (!sameChoices(choices.peek(), next)) {
          choices.set(next);
        }
        error.set(failure);
        loaded.set(true);
      });
      lastLoadedAt = Date.now();
    } catch {
      // This computer's own status is unavailable while the server restarts; the next
      // connection.opened event loads again. Stop holding the controls' place either way, so a
      // failed first read names this computer rather than waiting on a skeleton.
      loaded.set(true);
    }
  };

  const refresh = debounce(() => void load(), 50);
  const refreshOnReturn = () => {
    if (Date.now() - lastLoadedAt < FOCUS_REFRESH_THROTTLE_MS) return;
    refresh();
  };
  // Another computer's setup or shutdown sends this one no event, so the list is read again
  // when returning to the window (throttled), as well as on these events.
  useWindowReturn(refreshOnReturn);
  onSetup(() => {
    void load();
  });
  onDesktopEvent("account", refresh);
  onDesktopEvent("remote", refresh);
  onDesktopEvent("connection.opened", refresh);

  const devicesValue = { choices, multiple, loaded, error, refresh };

  return <DevicesScope.Provider value={devicesValue}>{children}</DevicesScope.Provider>;
}

export function useDevices() {
  return useScopeContext(DevicesScope);
}
