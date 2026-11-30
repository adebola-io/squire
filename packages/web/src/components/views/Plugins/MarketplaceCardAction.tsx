import { Cell, If, Switch } from "retend";
import { Icon } from "squire-ui";

import { DeviceMarks } from "@/components/ui/Device/DeviceMarks";
import type { DesktopMarketplaceEntry } from "@/platform/desktopClient";
import { LOCAL_DEVICE } from "@/platform/deviceScope";
import { useDevices } from "@/scopes/DevicesScope";
import { usePluginState } from "@/scopes/PluginScope";

import { MarketplaceInstallMenu } from "./MarketplaceInstallMenu";

import classes from "./Plugins.module.css";

/** Onboarding and the plugin page install on one computer; this keeps that entry point here. */
export { MarketplaceInstallAction } from "./MarketplaceInstallAction";

interface MarketplaceCardActionProps {
  entry: DesktopMarketplaceEntry;
}

/**
 * The computers a listing is on, beside its name: what the card says about it, not something to
 * press, so it sits in the card's text rather than with its action.
 */
export function MarketplaceCardMarks(props: MarketplaceCardActionProps) {
  const { entry } = props;
  const { listings } = usePluginState();
  const { multiple } = useDevices();
  const rows = listings(entry);
  const installed = Cell.derived(() =>
    rows
      .get()
      .filter((row) => row.installed)
      .map((row) => row.device),
  );
  const marked = Cell.derived(() => multiple.get() && installed.get().length > 0);
  // A mark on a computer with a newer release waiting says so in its tooltip.
  const notes = Cell.derived(
    () =>
      new Map(
        rows
          .get()
          .filter((row) => row.installed && row.update)
          .map((row) => [row.device, "update available"]),
      ),
  );
  return If(marked, () => <DeviceMarks devices={installed} notes={notes} />);
}

/**
 * A Discover card's trailing edge: the installed check once this computer has the listing,
 * otherwise a menu to install it on the computers that lack it.
 */
export function MarketplaceCardAction(props: MarketplaceCardActionProps) {
  const { entry } = props;
  const { listings } = usePluginState();
  const rows = listings(entry);
  const installedLocally = Cell.derived(() =>
    rows.get().some((row) => row.device === LOCAL_DEVICE && row.ready && row.installed),
  );
  // A computer whose catalog has not been read yet is neither installed nor missing.
  const missing = Cell.derived(() => rows.get().filter((row) => row.ready && !row.installed));
  const reachable = Cell.derived(() => missing.get().filter((row) => row.online).length);
  // Several computers cannot share one authorization pop-up, so a batch is only offered for a
  // Plugin that installs without a hosted sign-in.
  const batchable = Cell.derived(() => reachable.get() > 1 && entry.manifest.runtime !== "mcp");
  const action = Cell.derived(() =>
    installedLocally.get() || reachable.get() === 0 ? "installed" : "available",
  );

  return (
    <span class={classes.marketplaceCardTrailing}>
      {Switch(action, {
        available: () => (
          <MarketplaceInstallMenu entry={entry} rows={missing} batchable={batchable} />
        ),
        installed: () => (
          <span
            role="status"
            aria-label={`${entry.manifest.name} installed`}
            title="Installed"
            class={[classes.marketplaceCardAction, classes.marketplaceCardInstalled]}
          >
            <Icon name="checkmark" aria-hidden="true" />
          </span>
        ),
      })}
    </span>
  );
}
