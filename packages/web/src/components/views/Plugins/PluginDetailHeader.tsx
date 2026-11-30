import { Cell, If } from "retend";
import type { AsyncCell } from "retend";
import { Icon } from "squire-ui";

import { DeviceIcon } from "@/components/ui/DeviceIcon/DeviceIcon";
import { pluginIconUrl } from "@/platform/desktopClient";
import type { DesktopPlugin } from "@/platform/desktopClient";
import { LOCAL_DEVICE } from "@/platform/deviceScope";
import { useColorScheme } from "@/scopes/ColorSchemeScope";
import { deviceLabel, usePluginState } from "@/scopes/PluginScope";
import { pluralize } from "@/utils/misc";

import { MarketplaceSplitInstall } from "./MarketplaceSplitInstall";
import { PluginDetailMenu } from "./PluginDetailMenu";

import classes from "./Plugins.module.css";

interface PluginDetailHeaderProps {
  plugin: AsyncCell<DesktopPlugin | null>;
  /** Null for MCP plugins, which do not expose secrets here. */
  secretCount: AsyncCell<string | null>;
  onDelete: () => void;
  onPluginUpdated: (plugin: DesktopPlugin) => void;
  onRevalidate: () => void;
}

interface PluginDetailActionsProps {
  plugin: AsyncCell<DesktopPlugin | null>;
  onDelete: () => void;
  onPluginUpdated: (plugin: DesktopPlugin) => void;
  onRevalidate: () => void;
}

function PluginDetailActions(props: PluginDetailActionsProps) {
  const { plugin, onDelete, onPluginUpdated, onRevalidate } = props;
  const { selectedMarketplaceEntry } = usePluginState();
  const installableEntry = Cell.derivedAsync(async (get) => {
    const [installed, marketplaceEntry] = await Promise.all([
      get(plugin),
      get(selectedMarketplaceEntry),
    ]);
    return installed?.id === marketplaceEntry?.manifest.id &&
      installed?.runtime === marketplaceEntry?.manifest.runtime
      ? marketplaceEntry
      : null;
  });
  return (
    <div class={classes.detailHeaderActions}>
      {If(installableEntry, (entry) => (
        <MarketplaceSplitInstall entry={entry} />
      ))}
      <PluginDetailMenu
        plugin={plugin}
        onDelete={onDelete}
        onPluginUpdated={onPluginUpdated}
        onRevalidate={onRevalidate}
      />
    </div>
  );
}

function usePluginConnectionBadge() {
  const { selectedConnection } = usePluginState();
  return Cell.derivedAsync(async (get) => {
    if (get(selectedConnection.error) !== null) {
      return { tone: "expired" as const, label: "Connection status unavailable" };
    }
    const status = await get(selectedConnection);
    if (!status) return null;
    if (status.state === "connected") {
      return { tone: "connected" as const, label: "Connected" };
    }
    if (status.state === "expired") {
      return { tone: "expired" as const, label: "Reconnect needed" };
    }
    return { tone: "disconnected" as const, label: "Not connected" };
  });
}

function usePluginHeaderState(plugin: AsyncCell<DesktopPlugin | null>) {
  const colorScheme = useColorScheme();
  const { devices, marketplace, selectedDevice } = usePluginState();
  const connectionBadge = usePluginConnectionBadge();
  const isExperimental = Cell.derivedAsync(async (get) => {
    const id = (await get(plugin))?.id;
    return (
      (await get(marketplace)).catalog?.entries.some(
        (entry) => entry.manifest.id === id && entry.experimental,
      ) ?? false
    );
  });
  const name = Cell.derivedAsync(async (get) => (await get(plugin))?.name ?? "");
  const version = Cell.derivedAsync(async (get) => (await get(plugin))?.version ?? null);
  const description = Cell.derivedAsync(async (get) => (await get(plugin))?.description ?? "");
  const themeColor = Cell.derivedAsync(async (get) => (await get(plugin))?.themeColor ?? "");
  const disabled = Cell.derivedAsync(async (get) => !(await get(plugin))?.enabled);
  const actionCount = Cell.derivedAsync(async (get) =>
    pluralize((await get(plugin))?.actions.length ?? 0, "action", "actions"),
  );
  const eventCount = Cell.derivedAsync(async (get): Promise<string | null> => {
    const count = (await get(plugin))?.events?.length ?? 0;
    return count > 0 ? pluralize(count, "event", "events") : null;
  });
  // The icon is served by the computer the page acts on, so it comes through that computer.
  const iconUrl = Cell.derivedAsync(async (get) => {
    const id = (await get(plugin))?.id ?? "";
    return pluginIconUrl(get(selectedDevice), id, await get(colorScheme));
  });
  const deviceName = Cell.derived(() => deviceLabel(devices.get(), selectedDevice.get()));
  const showRemote = Cell.derived(() => selectedDevice.get() !== LOCAL_DEVICE);
  const deviceChoice = Cell.derived(
    () => devices.get().find((choice) => choice.id === selectedDevice.get()) ?? null,
  );
  return {
    connectionBadge,
    isExperimental,
    name,
    version,
    description,
    themeColor,
    disabled,
    actionCount,
    eventCount,
    iconUrl,
    deviceName,
    showRemote,
    deviceChoice,
  };
}

export function PluginDetailHeader(props: PluginDetailHeaderProps) {
  const { plugin, secretCount, onDelete, onPluginUpdated, onRevalidate } = props;
  const header = usePluginHeaderState(plugin);

  return (
    <header class={classes.detailHeader}>
      <div class={classes.detailPlaceholder}>
        <span class={classes.detailIconFrame} style={{ color: header.themeColor }}>
          <img src={header.iconUrl} alt="" aria-hidden="true" class={classes.detailIcon} />
        </span>
        <div class={classes.detailText}>
          <div class={classes.detailTitleRow}>
            <h1 title={header.name} class={classes.detailTitle}>
              {header.name}
            </h1>
            {If(header.isExperimental, () => (
              <span class={classes.pluginExperimentalBadge}>Experimental</span>
            ))}
            {If(header.disabled, () => (
              <span class={classes.detailDisabledBadge}>disabled</span>
            ))}
            {If(header.connectionBadge, (badge) => (
              <span data-state={badge.tone} class={classes.detailConnectionBadge}>
                {badge.label}
              </span>
            ))}
          </div>
          <p title={header.description} class={classes.detailDescription}>
            {header.description}
          </p>
          <p class={classes.detailMeta}>
            {If(header.showRemote, () => (
              <>
                {If(header.deviceChoice, {
                  true: (choice) => <DeviceIcon kind={choice.kind} />,
                  false: () => <DeviceIcon kind={null} />,
                })}
                <span title={header.deviceName}>{header.deviceName}</span>
                <span aria-hidden="true">•</span>
              </>
            ))}
            {If(header.version, (value) => (
              <>
                <span title={`Version ${value}`}>v{value}</span>
                <span aria-hidden="true">•</span>
              </>
            ))}
            <span class={classes.detailMetaItem}>
              <Icon name="extension" aria-hidden="true" class={classes.detailMetaIcon} />
              <span title={header.actionCount}>{header.actionCount}</span>
            </span>
            {If(header.eventCount, (count) => (
              <>
                <span aria-hidden="true">•</span>
                <span class={classes.detailMetaItem}>
                  <Icon name="bolt" aria-hidden="true" class={classes.detailMetaIcon} />
                  <span title={count}>{count}</span>
                </span>
              </>
            ))}
            {If(secretCount, (count) => (
              <>
                <span aria-hidden="true">•</span>
                <span class={classes.detailMetaItem}>
                  <Icon name="padlock" aria-hidden="true" class={classes.detailMetaIcon} />
                  <span title={count}>{count}</span>
                </span>
              </>
            ))}
          </p>
        </div>
      </div>
      <PluginDetailActions
        plugin={plugin}
        onDelete={onDelete}
        onPluginUpdated={onPluginUpdated}
        onRevalidate={onRevalidate}
      />
    </header>
  );
}
