import { Cell, For, If } from "retend";
import { Button, Icon } from "squire-ui";

import type { BrowserScopeKind, BrowserTab } from "@/platform/browserViewer";
import { browserThumbnailUrl, tabKey } from "@/platform/browserViewer";
import type { DeviceId } from "@/platform/deviceScope";

import { BrowserFavicon } from "./BrowserFavicon";

import classes from "./Browser.module.css";

interface Props {
  tabs: Cell<BrowserTab[]>;
  selected: Cell<string>;
  kind: BrowserScopeKind;
  id: string;
  /** The computer whose tabs these are. */
  device: Cell<DeviceId>;
  onSelect: (id: string) => void;
  onRemove: (id: string) => void;
  onClose: () => void;
}

interface TabCardProps extends Omit<Props, "tabs" | "onClose"> {
  item: BrowserTab;
}

function TabCard(props: TabCardProps) {
  const { item, selected, kind, id, device, onSelect, onRemove } = props;
  const title = item.title || item.url || "New tab";
  const thumbnail = Cell.derived(() => browserThumbnailUrl(device.get(), kind, id, item.tab));
  const active = Cell.derived(() => selected.get() === item.tab);
  const current = Cell.derived(() => (active.get() ? "page" : undefined));
  return (
    <li data-selected={active} class={classes.overviewCard}>
      <Button
        variant="ghost"
        type="button"
        title={title}
        aria-current={current}
        aria-label={`Open ${title}`}
        class={classes.overviewSelect}
        onClick={() => onSelect(item.tab)}
      >
        <span class={classes.overviewPreview}>
          <span class={classes.overviewPlaceholder}>Preview unavailable</span>
          <img
            src={thumbnail}
            alt=""
            loading="lazy"
            onError={(event) => {
              (event.currentTarget as HTMLImageElement).hidden = true;
            }}
          />
        </span>
        <span class={classes.overviewLabel}>
          <BrowserFavicon url={item.url} icon={item.favicon} />
          <span class={classes.overviewTitle}>{title}</span>
        </span>
      </Button>
      <Button
        variant="ghost"
        type="button"
        title={`Close ${title}`}
        aria-label={`Close ${title}`}
        class={classes.overviewRemove}
        onClick={() => onRemove(item.tab)}
      >
        <Icon name="cancel" aria-hidden="true" />
      </Button>
    </li>
  );
}

export function BrowserOverview(props: Props) {
  const { tabs, selected, kind, id, device, onSelect, onRemove, onClose } = props;
  const count = Cell.derived(
    () => `${tabs.get().length} ${tabs.get().length === 1 ? "tab" : "tabs"}`,
  );
  const empty = Cell.derived(() => tabs.get().length === 0);
  return (
    <section aria-label="Open browser tabs" class={classes.overview}>
      <header class={classes.overviewHeader}>
        <div class={classes.overviewHeading}>
          <h2>Tabs</h2>
          <span>{count}</span>
        </div>
        <Button variant="ghost" type="button" class={classes.overviewDone} onClick={onClose}>
          Done
        </Button>
      </header>
      {If(empty, () => (
        <p class={classes.overviewEmpty}>No open tabs.</p>
      ))}
      <ul class={classes.overviewGrid}>
        {For(
          tabs,
          (item) => (
            <TabCard
              item={item}
              selected={selected}
              kind={kind}
              id={id}
              device={device}
              onSelect={onSelect}
              onRemove={onRemove}
            />
          ),
          { key: tabKey },
        )}
      </ul>
    </section>
  );
}
