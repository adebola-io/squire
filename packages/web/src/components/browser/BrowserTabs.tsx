import { Cell, For } from "retend";
import { Button, FadeScroll, Icon } from "squire-ui";

import { tabKey, type BrowserTab } from "@/platform/browserViewer";

import { BrowserCollapseIcon } from "./BrowserChromeControls";
import { BrowserFavicon } from "./BrowserFavicon";

import classes from "./Browser.module.css";

interface Props {
  tabs: Cell<BrowserTab[]>;
  selected: Cell<string>;
  onSelect: (id: string) => void;
  onRemove: (id: string) => void;
  onOverview: () => void;
  overview: Cell<boolean>;
  onClose: () => void;
}

interface TabItemProps {
  tab: BrowserTab;
  selected: Cell<string>;
  onSelect: (id: string) => void;
  onRemove: (id: string) => void;
}

function BrowserTabItem(props: TabItemProps) {
  const { tab, selected, onSelect, onRemove } = props;
  const active = Cell.derived(() => selected.get() === tab.tab);
  const ariaCurrent = Cell.derived(() => (active.get() ? "page" : undefined));
  const title = tab.title || tab.url || "New tab";

  return (
    <div data-selected={active} class={classes.tab}>
      <Button
        variant="ghost"
        type="button"
        title={title}
        aria-current={ariaCurrent}
        class={classes.tabSelect}
        onClick={() => onSelect(tab.tab)}
      >
        <BrowserFavicon url={tab.url} icon={tab.favicon} />
        <span class={classes.tabTitle}>{title}</span>
      </Button>
      <Button
        variant="ghost"
        type="button"
        title={"Close " + title + " tab"}
        aria-label={"Close " + title + " tab"}
        class={classes.tabRemove}
        onClick={() => onRemove(tab.tab)}
      >
        <Icon name="cancel" aria-hidden="true" />
      </Button>
    </div>
  );
}

export function BrowserTabs(props: Props) {
  const { tabs, selected, onSelect, onRemove, onOverview, onClose, overview } = props;
  const count = Cell.derived(() => String(tabs.get().length));
  const overviewLabel = Cell.derived(() =>
    overview.get() ? "Return to browser tab" : `Show all ${count.get()} browser tabs`,
  );

  const overviewExpanded = Cell.derived(() => (overview.get() ? "true" : "false"));

  return (
    <nav aria-label="Browser tabs" class={classes.tabs}>
      <FadeScroll direction="horizontal" class={classes.tabScroller}>
        {For(
          tabs,
          (tab) => (
            <BrowserTabItem tab={tab} selected={selected} onSelect={onSelect} onRemove={onRemove} />
          ),
          { key: tabKey },
        )}
      </FadeScroll>
      <div class={classes.tabActions}>
        <Button
          variant="ghost"
          type="button"
          title={overviewLabel}
          aria-label={overviewLabel}
          aria-expanded={overviewExpanded}
          class={classes.mobileTabCount}
          onClick={onOverview}
        >
          {count}
        </Button>
        <Button
          variant="ghost"
          type="button"
          title="Collapse browser viewer (Esc)"
          aria-label="Collapse browser viewer"
          class={classes.tabCollapse}
          onClick={onClose}
        >
          <BrowserCollapseIcon />
        </Button>
      </div>
    </nav>
  );
}
