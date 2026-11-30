import { Cell, createScope, onSetup, useScopeContext } from "retend";
import type { JSX } from "retend/jsx-runtime";

import { getBrowserPresence, type BrowserPresence } from "@/platform/browserViewer";
import { LOCAL_DEVICE, type DeviceId } from "@/platform/deviceScope";
import { onDesktopEvent, onDevicesEvent } from "@/scopes/DesktopEventsScope";

interface BrowserPresenceContext {
  /** Each computer's open browser conversations and threads, as far as they are known here. */
  presence: Cell<Map<DeviceId, BrowserPresence>>;
  /** Keeps every paired computer `devices` holds loaded and current while it holds them. */
  watch: (devices: Cell<DeviceId[]>) => () => void;
}

interface BrowserPresenceProviderProps {
  children: JSX.Children;
}

const BrowserPresenceScope = createScope<BrowserPresenceContext>("BrowserPresence");
const EMPTY: BrowserPresence = { conversations: [], threads: [] };

/** Open browser conversations and threads, for this computer and for the one in front of the
 * person, invalidated by each computer's own push.
 */
export function BrowserPresenceProvider(props: BrowserPresenceProviderProps) {
  const { children } = props;
  const presence = Cell.source<Map<DeviceId, BrowserPresence>>(new Map());
  // Paired computers whose tabs are worth following (an open conversation's, or one whose
  // threads are listed), each counted once per watcher.
  const holds = new Map<DeviceId, number>();
  const watched = Cell.source<DeviceId[]>([]);
  const load = Cell.task(async (device: DeviceId) => {
    const next = await getBrowserPresence(device);
    presence.set(new Map(presence.peek()).set(device, next));
  });
  let queued = new Set<DeviceId>();
  const refresh = (device: DeviceId) => {
    if (load.pending.get()) {
      queued.add(device);
      return;
    }
    void load.runWith(device).finally(() => {
      if (queued.size === 0) return;
      const next = [...queued];
      queued = new Set();
      for (const pending of next) refresh(pending);
    });
  };
  const hold = (device: DeviceId) => {
    const count = (holds.get(device) ?? 0) + 1;
    holds.set(device, count);
    if (count > 1) return;
    watched.set([...holds.keys()]);
    refresh(device);
  };
  const drop = (device: DeviceId) => {
    const count = (holds.get(device) ?? 1) - 1;
    if (count > 0) {
      holds.set(device, count);
      return;
    }
    holds.delete(device);
    watched.set([...holds.keys()]);
    // Leaving a computer: take one last look, so the badges it keeps showing are as true as they
    // can be while nothing is following it any more.
    refresh(device);
  };
  // A computer is followed while anything is looking at it.
  const watch = (devices: Cell<DeviceId[]>) => {
    let held = new Set<DeviceId>();
    const stop = devices.runAndListen((next) => {
      const wanted = new Set(next.filter((device) => device !== LOCAL_DEVICE));
      for (const device of held) if (!wanted.has(device)) drop(device);
      for (const device of wanted) if (!held.has(device)) hold(device);
      held = wanted;
    });
    return () => {
      stop();
      for (const device of held) drop(device);
      held = new Set();
    };
  };

  onSetup(() => refresh(LOCAL_DEVICE));
  onDesktopEvent("browser.tabs.changed", (event) => {
    if (!event.metadataOnly) refresh(LOCAL_DEVICE);
  });
  onDesktopEvent("connection.opened", () => refresh(LOCAL_DEVICE));
  onDesktopEvent("resync", () => refresh(LOCAL_DEVICE));
  // A paired computer's tabs change on its own socket, and only while it is followed here.
  onDevicesEvent(watched, "browser.tabs.changed", (device, event) => {
    if (!event.metadataOnly) refresh(device);
  });

  const presenceValue = { presence, watch };

  return (
    <BrowserPresenceScope.Provider value={presenceValue}>{children}</BrowserPresenceScope.Provider>
  );
}

/** Every computer's presence, and the way to keep one of them loaded. */
export function useDevicePresence() {
  return useScopeContext(BrowserPresenceScope);
}

/** This computer's open browser conversations and threads. */
export function useBrowserPresence() {
  const { presence } = useScopeContext(BrowserPresenceScope);
  const here = Cell.derived(() => presence.get().get(LOCAL_DEVICE) ?? EMPTY);
  return here;
}
