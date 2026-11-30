import { Cell } from "retend";

import {
  installMarketplaceWasm,
  updateMarketplaceWasm,
  waitForMarketplaceOperation,
} from "@/platform/desktopClient";
import type { DesktopMarketplaceEntry } from "@/platform/desktopClient";
import type { DeviceId } from "@/platform/deviceScope";
import { openExternalPopup, type ExternalPopupHandle } from "@/platform/host";
import { usePluginState } from "@/scopes/PluginScope";

export interface ListingInstallRequest {
  /** The computer the install runs on. */
  device: DeviceId;
  /** That computer's own copy of the listing, which carries the release it should install. */
  entry: DesktopMarketplaceEntry;
  kind: "install" | "update";
  /** Opened during the click, so the browser does not block the authorization page. */
  popup: ExternalPopupHandle | null;
}

/**
 * Installs or updates a curated listing on one computer and reads that computer's plugin state
 * again. Every surface that installs a listing goes through here, so the post-install connection
 * flow (hosted OAuth pop-up or device pairing modal) and reload behave consistently everywhere.
 */
export function useListingInstall() {
  const { reloadDevice, pairingConnect, startOAuthConnection } = usePluginState();
  return Cell.task(async ({ device, entry, kind, popup }: ListingInstallRequest) => {
    let handedOff = false;
    try {
      const operation = await (kind === "update" ? updateMarketplaceWasm : installMarketplaceWasm)(
        device,
        entry,
      );
      const settled = await waitForMarketplaceOperation(device, operation.id);
      if (settled.status === "failed") {
        throw new Error(
          settled.error ?? (kind === "update" ? "Update failed." : "Installation failed."),
        );
      }
      if (settled.status !== "succeeded") return;
      const connection = entry.manifest.connection;
      // Post-install connection needs a verified install, so it can only follow one.
      if (kind !== "install" || (connection !== "oauth" && connection !== "pairing")) return;
      if (connection === "pairing") {
        pairingConnect.set({
          device,
          pluginId: entry.manifest.id,
          pluginName: entry.manifest.name,
        });
        return;
      }
      // A blocked pop-up leaves the Plugin installed but unconnected; the ⋯ menu
      // still offers Connect, so this is not a failure.
      if (!popup) return;
      // Hand off to PluginScope so unmounting MarketplaceDetail on `plugins.changed` does not
      // abort the OAuth flow and close the popup before it navigates.
      handedOff = true;
      startOAuthConnection(device, entry.manifest.id, popup);
    } finally {
      if (!handedOff) popup?.close();
      // Installing rewrote that computer's own marks, whatever the outcome.
      reloadDevice(device);
    }
  });
}

/**
 * The pop-up a hosted authorization rides in, opened during the click that starts an install.
 * A listing without hosted OAuth needs none.
 */
export function openAuthorizationPopup(entry: DesktopMarketplaceEntry) {
  if (entry.manifest.connection !== "oauth") return null;
  return openExternalPopup("squire-plugin-oauth", "popup=yes,width=520,height=720");
}
