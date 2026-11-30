import { Cell, onSetup } from "retend";

import {
  getPluginConnection,
  pollPluginConnection,
  startPluginConnection,
} from "@/platform/desktopClient";
import type { DeviceId } from "@/platform/deviceScope";
import { delay } from "@/utils/misc";

const PAIR_POLL_MS = 1500;

export interface PairingFlowOptions {
  /** Prompt shown once the QR code is ready to scan. */
  scanHint?: string;
  /** Message shown when pairing succeeds. */
  connectedStatus?: string;
  /** Called once the plugin reports `"connected"`. */
  onConnected?: () => void;
}

/**
 * Drives a plugin's QR pairing attempt (`POST /connection/start` + polling
 * `POST /connection/status`), cancelling cleanly on refresh or unmount.
 */
export function usePairingFlow(
  device: DeviceId | Cell<DeviceId>,
  pluginId: string,
  options: PairingFlowOptions = {},
) {
  const {
    scanHint = "Open the app on your phone and scan this QR code under Linked Devices.",
    connectedStatus = "Connected.",
    onConnected,
  } = options;
  const qrPngBase64 = Cell.source<string | null>(null);
  const status = Cell.source<string | null>("Generating QR code…");
  const expired = Cell.source(false);
  const readDevice = () => (typeof device === "string" ? device : device.peek());

  const flow = Cell.task(async (active: boolean, signal: AbortSignal) => {
    if (!active) return;
    const targetDevice = readDevice();
    Cell.batch(() => {
      expired.set(false);
      qrPngBase64.set(null);
      status.set("Generating QR code…");
    });
    try {
      const existing = await getPluginConnection(targetDevice, pluginId, signal).catch(() => null);
      if (signal.aborted) return;
      if (existing?.state === "connected") {
        status.set(connectedStatus);
        onConnected?.();
        return;
      }
      const started = await startPluginConnection(targetDevice, pluginId);
      if (signal.aborted) return;
      if (started.kind !== "pairing") {
        throw new Error("Plugin did not start a pairing flow.");
      }
      Cell.batch(() => {
        qrPngBase64.set(started.qrPngBase64);
        status.set(scanHint);
      });

      for (;;) {
        try {
          await delay(PAIR_POLL_MS, signal);
        } catch {
          return;
        }
        const polled = await pollPluginConnection(targetDevice, pluginId, started.attemptId);
        if (signal.aborted) return;
        if (polled.qrPngBase64) {
          qrPngBase64.set(polled.qrPngBase64);
        }
        if (polled.state === "connected") {
          status.set(connectedStatus);
          onConnected?.();
          return;
        }
        if (polled.state === "expired") {
          Cell.batch(() => {
            expired.set(true);
            status.set("QR code expired.");
          });
          return;
        }
        if (polled.state === "failed") {
          expired.set(true);
          throw new Error(polled.error ?? "Pairing failed. Try again.");
        }
      }
    } catch (cause) {
      if (signal.aborted) return;
      expired.set(true);
      throw cause instanceof Error ? cause : new Error("Could not start pairing.");
    }
  });

  const error = Cell.derived(() => flow.error.get()?.message ?? null);

  onSetup(() => {
    void flow.runWith(true);
    return () => {
      void flow.runWith(false);
    };
  });

  return {
    qrPngBase64,
    status,
    error,
    expired,
    refresh: () => void flow.runWith(true),
  };
}
