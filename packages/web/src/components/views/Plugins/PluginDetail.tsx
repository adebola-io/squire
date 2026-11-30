import { Cell, If, Switch } from "retend";
import type { AsyncCell } from "retend";
import { Tabs } from "squire-ui";
import type { TabOption } from "squire-ui";

import type {
  DesktopMarketplaceEntry,
  DesktopPlugin,
  DesktopPluginSecretsResponse,
} from "@/platform/desktopClient";
import { usePluginState } from "@/scopes/PluginScope";
import { pluralize } from "@/utils/misc";

import { MarketplaceInstallAction } from "./MarketplaceCardAction";
import { PluginActionList } from "./PluginDetailActions";
import { PluginEventList } from "./PluginDetailEvents";
import { PluginDetailHeader } from "./PluginDetailHeader";
import { PluginSecretList } from "./PluginDetailSecrets";
import { PluginOverview } from "./PluginOverview";

import classes from "./Plugins.module.css";

type PluginDetailTab = "overview" | "actions" | "events" | "secrets";

const pluginDetailTabs: TabOption<PluginDetailTab>[] = [
  { value: "overview", label: "Overview" },
  { value: "actions", label: "Actions" },
  { value: "events", label: "Events" },
  { value: "secrets", label: "Secrets" },
];

type CuratedEntry = DesktopMarketplaceEntry & { installedVersion?: string | null };

interface CuratedOverviewProps {
  entry: CuratedEntry;
}

/** Overview for a curated install, including an update waiting for approval. */
function CuratedOverview(props: CuratedOverviewProps) {
  const { entry } = props;
  const { selectedDevice } = usePluginState();
  const description = entry.overview || entry.manifest.description;
  return (
    <>
      <PluginOverview
        description={description}
        version={entry.installedVersion ?? undefined}
        update={entry.update}
        categories={entry.categories}
        publishedAt={entry.publishedAt}
      />
      {If(Boolean(entry.update), () => (
        <div class={classes.marketplaceUpdate}>
          {If(selectedDevice, (device) => (
            <MarketplaceInstallAction entry={entry} device={device} />
          ))}
        </div>
      ))}
    </>
  );
}

interface PluginDetailProps {
  plugin: AsyncCell<DesktopPlugin | null>;
  /** Secrets loaded with the page so counts and rows render together. */
  secrets: AsyncCell<DesktopPluginSecretsResponse>;
  onSecretsRevalidate: () => void;
}

/** Create a fresh plugin page per selection so tabs and searches reset between plugins. */
export function PluginDetail(props: PluginDetailProps) {
  const { plugin, secrets, onSecretsRevalidate } = props;
  const { applyPlugin, clearSelection, reloadDevice, selectedDevice, selectedMarketplaceEntry } =
    usePluginState();
  const tab = Cell.source<PluginDetailTab>("overview");
  const curatedEntry = Cell.derivedAsync(async (get) => {
    const current = await get(plugin);
    const entry = await get(selectedMarketplaceEntry);
    if (!current || !entry) return null;
    return current.id === entry.manifest.id && current.runtime === entry.manifest.runtime
      ? { ...entry, installedVersion: current.version }
      : null;
  });
  const runtime = Cell.derivedAsync(async (get) => (await get(plugin))?.runtime ?? "wasm");
  const events = Cell.derivedAsync(async (get) => (await get(plugin))?.events ?? []);
  const hasEvents = Cell.derivedAsync(async (get) => (await get(events)).length > 0);
  const hasSecrets = Cell.derivedAsync(
    async (get) => (await get(runtime)) === "wasm" && (await get(secrets)).secrets.length > 0,
  );
  const tabs = Cell.derivedAsync(async (get) => {
    const [showEvents, showSecrets] = await Promise.all([get(hasEvents), get(hasSecrets)]);
    return pluginDetailTabs.filter(
      (item) =>
        (item.value !== "events" || showEvents) && (item.value !== "secrets" || showSecrets),
    );
  });
  const activeTab = Cell.derivedAsync(async (get): Promise<PluginDetailTab> => {
    const current = get(tab);
    if (current === "events" && !(await get(hasEvents))) return "overview";
    if (current === "secrets" && !(await get(hasSecrets))) return "overview";
    return current;
  });
  const detailDisabled = Cell.derivedAsync(async (get) => !(await get(plugin))?.enabled);
  const secretCount = Cell.derivedAsync(async (get): Promise<string | null> => {
    if (!(await get(hasSecrets))) return null;
    const count = (await get(secrets)).secrets.filter((secret) => secret.configured).length;
    return `${pluralize(count, "secret", "secrets")} configured`;
  });

  return (
    <section class={classes.plugins}>
      <div data-disabled={detailDisabled} data-runtime={runtime} class={classes.detailContent}>
        <button type="button" class={classes.backButton} onClick={clearSelection}>
          ← Plugins
        </button>
        <PluginDetailHeader
          plugin={plugin}
          secretCount={secretCount}
          onDelete={clearSelection}
          onPluginUpdated={applyPlugin}
          onRevalidate={() => reloadDevice(selectedDevice.get())}
        />
        {If(tabs, (visibleTabs) => (
          <Tabs
            value={tab}
            tabs={visibleTabs}
            label="Plugin detail"
            class={classes.detailTabs}
            onChange={(value) => tab.set(value)}
          />
        ))}
        {Switch(activeTab, {
          overview: () =>
            If(curatedEntry, {
              true: (entry) => <CuratedOverview entry={entry} />,
              false: () =>
                If(plugin, (item) => (
                  <PluginOverview
                    description={item.description}
                    version={item.version ?? undefined}
                  />
                )),
            }),
          actions: () => <PluginActionList plugin={plugin} onPluginUpdated={applyPlugin} />,
          events: () => <PluginEventList events={events} />,
          secrets: () => (
            <PluginSecretList
              plugin={plugin}
              secretsResponse={secrets}
              onSecretsRevalidate={onSecretsRevalidate}
            />
          ),
        })}
      </div>
    </section>
  );
}
