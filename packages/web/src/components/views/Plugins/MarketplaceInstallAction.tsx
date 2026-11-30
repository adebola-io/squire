import { Cell, If, Switch } from "retend";
import { Button, Icon } from "squire-ui";

import { ErrorToast } from "@/components/ui/ErrorToast";
import type { DesktopMarketplaceEntry } from "@/platform/desktopClient";
import { LOCAL_DEVICE, type DeviceId } from "@/platform/deviceScope";
import { usePluginState } from "@/scopes/PluginScope";

import { openAuthorizationPopup, useListingInstall } from "./marketplaceInstall";
import { MarketplaceMcpConnect } from "./MarketplaceMcpConnect";

import classes from "./Plugins.module.css";

interface MarketplaceInstallActionProps {
  entry: DesktopMarketplaceEntry;
  /** The computer the action runs on; this one unless the page names another. */
  device?: DeviceId;
  compact?: boolean;
  /** Show the retry wording after a failed connection attempt. */
  retry?: boolean;
  /** "outline" where the button is one of several in a list, so it does not compete with the
   * page's own primary action. */
  variant?: "primary" | "outline";
}

type InstallActionState = "offline" | "installed" | "update" | "available";

interface InstallButtonProps {
  kind: "install" | "update";
  compact: boolean;
  busy: Cell<boolean>;
  /** The words on the button. */
  label: string;
  /** What it does, for a compact button that has no room for words. */
  title: string;
  variant: "primary" | "outline";
  onRun: () => void;
}

/** Install or update, as a full button or as a card's compact one. */
function InstallButton(props: InstallButtonProps) {
  const { kind, compact, busy, label, title, variant, onRun } = props;
  const busyLabel = kind === "update" ? "Updating…" : "Installing…";
  const buttonVariant = variant === "outline" ? "outline" : undefined;

  return If(compact, {
    true: () => (
      <button
        type="button"
        title={title}
        aria-label={title}
        disabled={busy}
        class={classes.marketplaceCardAction}
        onClick={onRun}
      >
        {If(kind === "update", {
          true: () => <Icon name="upload" aria-hidden="true" />,
          false: () => <Icon name="plus" aria-hidden="true" />,
        })}
      </button>
    ),
    false: () => (
      <Button type="button" variant={buttonVariant} disabled={busy} onClick={onRun}>
        {If(busy, {
          true: () => busyLabel,
          false: () => label,
        })}
      </Button>
    ),
  });
}

/** One computer's action for a curated listing: install it, update it, or say it cannot be
 * reached. Removal is the listing page's own row action, alongside this one.
 */
export function MarketplaceInstallAction(props: MarketplaceInstallActionProps) {
  const {
    entry,
    device = LOCAL_DEVICE,
    compact = false,
    retry = false,
    variant = "primary",
  } = props;
  const { listings } = usePluginState();
  const rows = listings(entry);
  const row = Cell.derived(() => rows.get().find((item) => item.device === device) ?? null);
  const install = useListingInstall();
  const busy = Cell.derived(() => install.pending.get());
  const error = Cell.derived(() => install.error.get()?.message ?? null);
  const state = Cell.derived((): InstallActionState => {
    const current = row.get();
    if (current !== null && !current.online) return "offline";
    if (current?.installed) return current.update ? "update" : "installed";
    return "available";
  });

  const run = (kind: "install" | "update") => {
    const target = row.get()?.entry ?? entry;
    void install.runWith({
      device,
      entry: target,
      kind,
      popup: kind === "install" ? openAuthorizationPopup(target) : null,
    });
  };
  const label = (kind: "install" | "update") => {
    if (retry) return "Retry";
    if (kind === "update")
      return `Update to ${row.get()?.update?.version ?? entry.manifest.version}`;
    return "Install";
  };
  const button = (kind: "install" | "update") => (
    <InstallButton
      kind={kind}
      compact={compact}
      busy={busy}
      label={label(kind)}
      title={`${label(kind)} ${entry.manifest.name}`}
      variant={variant}
      onRun={() => run(kind)}
    />
  );

  return (
    <>
      {Switch(state, {
        offline: () =>
          If(compact, {
            true: () => null,
            false: () => <span class={classes.pluginDisabled}>Offline</span>,
          }),
        installed: () =>
          If(compact, {
            true: () => (
              <span
                role="status"
                aria-label={`${entry.manifest.name} installed`}
                title="Installed"
                class={[classes.marketplaceCardAction, classes.marketplaceCardInstalled]}
              >
                <Icon name="checkmark" aria-hidden="true" />
              </span>
            ),
            false: () => <span class={classes.pluginDisabled}>Installed</span>,
          }),
        update: () => button("update"),
        available: () =>
          Switch(entry.manifest.runtime, {
            mcp: () => (
              <MarketplaceMcpConnect
                entry={entry}
                device={device}
                iconTrigger={compact}
                retry={retry}
              />
            ),
            wasm: () => button("install"),
          }),
      })}
      <ErrorToast error={error} />
    </>
  );
}
