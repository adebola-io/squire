import { Cell, type SourceCell } from "retend";
import { useRouteQuery } from "retend/router";

import { DesktopRequestError } from "@/platform/desktopClient";
import { isDeviceId, LOCAL_DEVICE, type DeviceId } from "@/platform/deviceScope";
import { useDevices } from "@/scopes/DevicesScope";
import { errorMessage } from "@/utils/misc";

/**
 * The computer the Settings sections are for: `?device`, or this computer. A query value that
 * names no paired computer is ignored, so a stale or hand-edited link opens this computer's
 * settings. Choosing another computer writes the query; this computer's own is left out of it.
 */
export function useSettingsDevice(): SourceCell<DeviceId> {
  const query = useRouteQuery();
  const { choices } = useDevices();
  const requested = query.get("device");
  const settled = Cell.derived<DeviceId>(() => {
    const id = requested.get();
    if (!isDeviceId(id)) return LOCAL_DEVICE;
    const offered = choices.get();
    // Before the account's computers have arrived, a link that names one is taken at its word.
    if (offered.length === 0) return id;
    return offered.some((choice) => choice.id === id && !choice.unpaired) ? id : LOCAL_DEVICE;
  });
  const device = Cell.source<DeviceId>(settled.get());
  // The route is the source of truth: the picker's choice is written to it, and going back or
  // following a link brings the choice back.
  settled.listen((next) => {
    if (device.peek() !== next) device.set(next);
  });
  device.listen((next) => {
    const current = requested.peek();
    if (current === next || (next === LOCAL_DEVICE && current === null)) return;
    void (next === LOCAL_DEVICE ? query.delete("device") : query.set("device", next));
  });
  return device;
}

/** Failure text for a request to `device`: a computer that could not be reached says so by name. */
export function useDeviceFailure(device: Cell<DeviceId>): (cause: unknown) => string {
  const { choices } = useDevices();
  return (cause) => {
    const name = choices.get().find((choice) => choice.id === device.get())?.name ?? null;
    if (cause instanceof DesktopRequestError && cause.unreachable && name !== null) {
      return `${name} is offline.`;
    }
    return errorMessage(cause);
  };
}

/** `path` on `device`. This computer is the default, so it stays out of the query. */
export function settingsPath(path: string, device: DeviceId): string {
  return device === LOCAL_DEVICE ? path : `${path}?device=${encodeURIComponent(device)}`;
}

/** A provider's page on `device`, optionally on one of its tabs. */
export function providerPath(id: string, device: DeviceId, tab?: "models" | "connection"): string {
  const path = settingsPath(`/settings/providers/${encodeURIComponent(id)}`, device);
  if (tab === undefined) return path;
  return `${path}${path.includes("?") ? "&" : "?"}tab=${tab}`;
}
