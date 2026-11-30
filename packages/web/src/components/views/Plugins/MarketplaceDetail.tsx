import { Cell, If, Switch } from "retend";
import { Icon, Tabs } from "squire-ui";
import type { TabOption } from "squire-ui";

import type { DesktopMarketplaceEntry } from "@/platform/desktopClient";
import { useColorScheme } from "@/scopes/ColorSchemeScope";
import { usePluginState } from "@/scopes/PluginScope";
import { pluralize } from "@/utils/misc";

import { MarketplaceDeleteMenu } from "./MarketplaceDeleteMenu";
import { MarketplaceSplitInstall } from "./MarketplaceSplitInstall";
import { PluginEventList } from "./PluginDetailEvents";
import { PluginOverview } from "./PluginOverview";

import classes from "./Plugins.module.css";

type MarketplaceDetailTab = "overview" | "events";

const marketplaceDetailTabs: TabOption<MarketplaceDetailTab>[] = [
  { value: "overview", label: "Overview" },
  { value: "events", label: "Events" },
];

interface MarketplaceDetailProps {
  entry: DesktopMarketplaceEntry;
}

/** Browse a curated listing, and what it is on each computer; installed plugins use the
 * existing management page.
 */
export function MarketplaceDetail(props: MarketplaceDetailProps) {
  const { entry } = props;
  const { clearSelection } = usePluginState();
  const scheme = useColorScheme();
  const tab = Cell.source<MarketplaceDetailTab>("overview");
  const iconUrl = Cell.derived(() => `${entry.iconUrl}?variant=${scheme.get()}`);
  const typeLabel = entry.manifest.runtime === "wasm" ? "Plugin" : "MCP connector";
  const description = entry.overview || entry.manifest.description;
  const events = entry.manifest.events ?? [];
  const hasEvents = events.length > 0;
  const eventCount = hasEvents ? pluralize(events.length, "event", "events") : null;

  return (
    <section class={classes.plugins}>
      <div class={classes.detailContent}>
        <button type="button" class={classes.backButton} onClick={clearSelection}>
          ← Plugins
        </button>
        <header class={classes.detailHeader}>
          <div class={classes.detailPlaceholder}>
            <span class={classes.detailIconFrame} style={{ color: entry.manifest.themeColor }}>
              <img src={iconUrl} alt="" aria-hidden="true" class={classes.detailIcon} />
            </span>
            <div class={classes.detailText}>
              <div class={classes.detailTitleRow}>
                <h1 class={classes.detailTitle}>{entry.manifest.name}</h1>
                {If(entry.experimental, () => (
                  <span class={classes.pluginExperimentalBadge}>Experimental</span>
                ))}
              </div>
              <p class={classes.detailDescription}>{entry.manifest.description}</p>
              <p class={classes.detailMeta}>
                {If(Boolean(entry.manifest.version), () => (
                  <>
                    <span>v{entry.manifest.version}</span>
                    <span aria-hidden="true">•</span>
                  </>
                ))}
                <span>{typeLabel}</span>
                {If(eventCount, (count) => (
                  <>
                    <span aria-hidden="true">•</span>
                    <span class={classes.detailMetaItem}>
                      <Icon name="bolt" aria-hidden="true" class={classes.detailMetaIcon} />
                      <span title={count}>{count}</span>
                    </span>
                  </>
                ))}
              </p>
            </div>
          </div>
          <div class={classes.detailHeaderActions}>
            <MarketplaceSplitInstall entry={entry} />
            <MarketplaceDeleteMenu entry={entry} />
          </div>
        </header>
        {If(hasEvents, () => (
          <Tabs
            value={tab}
            tabs={marketplaceDetailTabs}
            label="Plugin detail"
            class={classes.detailTabs}
            onChange={(value) => tab.set(value)}
          />
        ))}
        {Switch(tab, {
          overview: () => (
            <PluginOverview
              description={description}
              version={entry.manifest.version ?? undefined}
              categories={entry.categories}
              publishedAt={entry.publishedAt}
            />
          ),
          events: () => <PluginEventList events={events} />,
        })}
      </div>
    </section>
  );
}
