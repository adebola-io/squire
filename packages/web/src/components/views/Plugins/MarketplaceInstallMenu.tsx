import { Menu } from "innate-ui";
import { Cell, For, If } from "retend";
import { Icon } from "squire-ui";

import { DeviceIcon } from "@/components/ui/DeviceIcon/DeviceIcon";
import { ErrorToast } from "@/components/ui/ErrorToast";
import { OptionsMenuContent, OptionsMenuItem, OptionsMenuLabel } from "@/components/ui/OptionsMenu";
import type { DesktopMarketplaceEntry } from "@/platform/desktopClient";
import { useDevices } from "@/scopes/DevicesScope";
import { usePluginState, type DeviceListing } from "@/scopes/PluginScope";

import { openAuthorizationPopup, useListingInstall } from "./marketplaceInstall";

import classes from "./Plugins.module.css";

interface MarketplaceInstallMenuProps {
  entry: DesktopMarketplaceEntry;
  /** The computers that do not have the listing yet, in device order. */
  rows: Cell<DeviceListing[]>;
  /** Whether there is more than one reachable computer to install on. */
  batchable: Cell<boolean>;
}

/** The row's tooltip: its name, and why it cannot be chosen when it is offline. */
const rowTitle = (row: DeviceListing) => (row.online ? row.name : `${row.name} is offline`);

function useCardInstall(entry: DesktopMarketplaceEntry, rows: Cell<DeviceListing[]>) {
  const { mcpConnect } = usePluginState();
  const install = useListingInstall();
  const busy = Cell.derived(() => install.pending.get());
  const error = Cell.derived(() => install.error.get()?.message ?? null);

  const installOn = (row: DeviceListing) => {
    const target = row.entry ?? entry;
    if (target.manifest.runtime === "mcp") {
      mcpConnect.set({ entry: target, device: row.device });
      return;
    }
    void install.runWith({
      device: row.device,
      entry: target,
      kind: "install",
      popup: openAuthorizationPopup(target),
    });
  };
  // Several computers cannot share one authorization pop-up, so a batch installs without one:
  // each computer's Connect stays available from its own page afterwards.
  const installOnEach = () => {
    void (async () => {
      for (const row of rows.get()) {
        if (!row.online) continue;
        const target = row.entry ?? entry;
        await install
          .runWith({ device: row.device, entry: target, kind: "install", popup: null })
          .catch(() => null);
      }
    })();
  };
  // With no other computer paired, the only row is this one.
  const installHere = () => {
    const [here] = rows.get();
    if (here !== undefined && here.online && !busy.get()) installOn(here);
  };

  return { busy, error, installOn, installOnEach, installHere };
}

interface InstallTriggerProps {
  name: string;
  busy: Cell<boolean>;
  onClick?: () => void;
}

function InstallTrigger(props: InstallTriggerProps) {
  const { name, busy, onClick } = props;
  return (
    <button
      type="button"
      title={`Install ${name}`}
      aria-label={`Install ${name}`}
      class={classes.marketplaceCardAction}
      onClick={onClick}
    >
      {If(busy, {
        true: () => (
          <Icon name="loading" aria-hidden="true" class={classes.marketplaceCardSpinner} />
        ),
        false: () => (
          <span aria-hidden="true" class={classes.marketplaceCardPlus}>
            +
          </span>
        ),
      })}
    </button>
  );
}

/**
 * The "+" on a Discover card. With other computers paired it opens the menu of computers it can
 * be installed on; with one, it installs here.
 */
export function MarketplaceInstallMenu(props: MarketplaceInstallMenuProps) {
  const { entry, rows, batchable } = props;
  const { multiple } = useDevices();
  const install = useCardInstall(entry, rows);
  const name = entry.manifest.name;

  return (
    <>
      {If(multiple, {
        false: () => (
          <InstallTrigger name={name} busy={install.busy} onClick={install.installHere} />
        ),
        true: () => (
          <Menu align="end">
            <Menu.Trigger>
              <InstallTrigger name={name} busy={install.busy} />
            </Menu.Trigger>
            <OptionsMenuContent aria-label={`Install ${name}`}>
              <OptionsMenuLabel>Install on…</OptionsMenuLabel>
              {For(
                rows,
                (row) => (
                  <OptionsMenuItem
                    textValue={row.name}
                    title={rowTitle(row)}
                    disabled={!row.online}
                    onClick={() => install.installOn(row)}
                  >
                    <Menu.Item.Start>
                      <DeviceIcon kind={row.kind} />
                    </Menu.Item.Start>
                    {row.name}
                  </OptionsMenuItem>
                ),
                { key: "device" },
              )}
              {If(batchable, () => (
                <OptionsMenuItem onClick={install.installOnEach}>
                  <Menu.Item.Start>
                    <Icon name="plus" aria-hidden="true" />
                  </Menu.Item.Start>
                  All of these
                </OptionsMenuItem>
              ))}
            </OptionsMenuContent>
          </Menu>
        ),
      })}
      <ErrorToast error={install.error} />
    </>
  );
}
