import { Cell, If } from "retend";
import { Button, Icon } from "squire-ui";

import type { SharedBrowserTab } from "@/platform/browserViewer";

import { BrowserFavicon } from "./BrowserFavicon";

import classes from "./Browser.module.css";

interface BrowserTabRowProps {
  tab: SharedBrowserTab;
  selected: Cell<string>;
  onSelect: (id: string) => void;
  onRemove: (id: string) => void;
}

/** One tab under its owner's heading: selecting it shows it, the cross closes the real page. */
export function BrowserTabRow(props: BrowserTabRowProps) {
  const { tab, selected, onSelect, onRemove } = props;
  const active = Cell.derived(() => selected.get() === tab.tab);
  const ariaCurrent = Cell.derived(() => (active.get() ? "page" : undefined));
  const title = tab.title || tab.url || "New tab";
  const working = tab.working === true;
  const hint = tab.url || title;

  return (
    <li data-selected={active} class={classes.tabRow}>
      <Button
        variant="ghost"
        type="button"
        title={hint}
        aria-current={ariaCurrent}
        class={classes.tabRowSelect}
        onClick={() => onSelect(tab.tab)}
      >
        <BrowserFavicon url={tab.url} icon={tab.favicon} />
        <span class={classes.tabRowTitle}>{title}</span>
        {If(working, () => (
          <span role="img" aria-label="Agent working" class={classes.tabRowWorking} />
        ))}
      </Button>
      <Button
        variant="ghost"
        type="button"
        title={"Close " + title}
        aria-label={"Close " + title + " tab"}
        class={classes.tabRowRemove}
        onClick={() => onRemove(tab.tab)}
      >
        <Icon name="cancel" aria-hidden="true" />
      </Button>
    </li>
  );
}
