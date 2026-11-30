import { Cell, If } from "retend";

import { pluginIconUrl } from "@/platform/desktopClient";
import type { DesktopMarketplaceEntry, DesktopPlugin } from "@/platform/desktopClient";
import { LOCAL_DEVICE, type DeviceId } from "@/platform/deviceScope";
import { useColorScheme } from "@/scopes/ColorSchemeScope";
import { usePluginState } from "@/scopes/PluginScope";

import { MarketplaceCardAction, MarketplaceCardMarks } from "./MarketplaceCardAction";

import classes from "./Plugins.module.css";

interface PluginCardProps {
  /** An installed plugin, as `device`'s own index has it. */
  plugin?: DesktopPlugin;
  /** A catalog listing, as this computer's marketplace snapshot has it. */
  listing?: DesktopMarketplaceEntry;
  /** The computer an installed plugin lives on; listing cards speak for every computer. */
  device?: DeviceId;
}

/** One plugin: an installed one on its computer, or a Discover listing with its own action. */
export function PluginCard(props: PluginCardProps) {
  const { plugin: installed = null, listing = null, device = LOCAL_DEVICE } = props;
  const { selectPlugin, selectMarketplaceEntry, marketplace: marketplaceState } = usePluginState();
  const colorScheme = useColorScheme();
  const plugin = listing?.manifest ?? installed;
  const { id = "", name = "", version = null, description = "", themeColor = "" } = plugin ?? {};
  const enabled = listing ? true : (installed?.enabled ?? true);
  const disabled = listing ? undefined : !enabled;
  // A Discover card reads its listing from this computer's catalog, whichever computer it is on.
  const isExperimental = Cell.derived(() => {
    const found =
      listing ?? marketplaceState.get().catalog?.entries.find((entry) => entry.manifest.id === id);
    return found?.experimental ?? false;
  });
  const showVersion = Cell.derived(() => Boolean(version) && !isExperimental.get());
  const iconUrl = Cell.derived(() =>
    listing
      ? `${listing.iconUrl}?variant=${colorScheme.get()}`
      : pluginIconUrl(device, id, colorScheme.get()),
  );
  const open = () => {
    if (listing) {
      selectMarketplaceEntry(listing);
      return;
    }
    if (installed) selectPlugin(installed, device);
  };
  const action = listing ? <MarketplaceCardAction entry={listing} /> : null;
  const marks = listing ? <MarketplaceCardMarks entry={listing} /> : null;
  const cardClass = listing ? classes.marketplaceCard : undefined;

  return (
    <li class={cardClass}>
      <button
        type="button"
        data-disabled={disabled}
        title={`Open ${name}`}
        aria-label={`Open ${name}`}
        class={classes.pluginCard}
        onClick={open}
      >
        <span class={classes.pluginIconFrame} style={{ color: themeColor }}>
          <img src={iconUrl} alt="" aria-hidden="true" class={classes.pluginIcon} />
        </span>
        <span class={classes.pluginText}>
          <span class={classes.pluginNameRow}>
            <span title={name} class={classes.pluginName}>
              {name}
            </span>
            {If(isExperimental, () => (
              <span class={classes.pluginExperimentalBadge}>Experimental</span>
            ))}
            {If(showVersion, () => (
              <span title={`Version ${version}`} class={classes.pluginVersion}>
                v{version}
              </span>
            ))}
            {If(!enabled, () => (
              <span class={classes.pluginDisabled}>Disabled</span>
            ))}
            {marks}
          </span>
          <span title={description} class={classes.pluginDescription}>
            {description}
          </span>
        </span>
      </button>
      {action}
    </li>
  );
}
