import { Popover } from "innate-ui";
import { Cell, For } from "retend";
import { Button, Icon } from "squire-ui";

import { optionsMenuClasses } from "@/components/ui/OptionsMenu";
import type { BrowserScopeKind, SharedBrowserTab } from "@/platform/browserViewer";

import {
  groupKey,
  groupTabs,
  ownerIcon,
  ownerTitle,
  rowKey,
  type BrowserTabGroup,
} from "./browserTabOwners";
import { BrowserTabRow } from "./BrowserTabRow";
import { BrowserTabsIcon } from "./BrowserTabsIcon";

import classes from "./Browser.module.css";

interface BrowserTabListProps {
  kind: BrowserScopeKind;
  id: string;
  tabs: Cell<SharedBrowserTab[]>;
  selected: Cell<string>;
  open: Cell<boolean>;
  onOpenChange: (open: boolean) => void;
  onSelect: (id: string) => void;
  onRemove: (id: string) => void;
}

/** The address bar's Tabs toggle and the list it drops: every tab of the one browser, under the
 * chat or agent thread that controls it. The list floats over the page, so the page never
 * resizes when it opens. */
export function BrowserTabList(props: BrowserTabListProps) {
  const { kind, id, tabs, selected, open, onOpenChange, onSelect, onRemove } = props;
  const groups = Cell.derived(() => groupTabs(tabs.get(), { kind, id }));
  const label = Cell.derived(() => (open.get() ? "Hide tabs" : "Show tabs"));

  return (
    <Popover open={open} side="bottom" align="start" sideOffset={12} onOpenChange={onOpenChange}>
      <Popover.Trigger>
        <Button
          variant="ghost"
          type="button"
          title={label}
          aria-label={label}
          aria-controls="browser-tab-list"
          data-open={open}
          class={classes.tabListToggle}
        >
          <BrowserTabsIcon />
        </Button>
      </Popover.Trigger>
      <Popover.Content
        id="browser-tab-list"
        aria-label="Tabs"
        autoFocus={false}
        showArrow={false}
        class={[optionsMenuClasses.surface, classes.tabList]}
      >
        {() => (
          <>
            <h2 class={classes.tabListHeading}>Tabs</h2>
            {For(
              groups,
              (group) => (
                <BrowserTabGroupSection
                  group={group}
                  groups={groups}
                  selected={selected}
                  onSelect={onSelect}
                  onRemove={onRemove}
                />
              ),
              { key: groupKey },
            )}
          </>
        )}
      </Popover.Content>
    </Popover>
  );
}

interface GroupProps {
  group: BrowserTabGroup;
  groups: Cell<BrowserTabGroup[]>;
  selected: Cell<string>;
  onSelect: (id: string) => void;
  onRemove: (id: string) => void;
}

function BrowserTabGroupSection(props: GroupProps) {
  const { group, groups, selected, onSelect, onRemove } = props;
  const title = ownerTitle(group.owner);
  const headingId = "browser-tab-owner-" + group.key.replace(":", "-");
  const rows = Cell.derived(() => groups.get().find((item) => item.key === group.key)?.tabs ?? []);

  return (
    <section aria-labelledby={headingId} class={classes.tabGroup}>
      <h3 id={headingId} title={title} class={classes.tabGroupHeading}>
        <Icon name={ownerIcon(group.owner)} aria-hidden="true" class={classes.tabGroupIcon} />
        <span class={classes.tabGroupTitle}>{title}</span>
      </h3>
      <ul class={classes.tabGroupRows}>
        {For(
          rows,
          (tab) => (
            <BrowserTabRow tab={tab} selected={selected} onSelect={onSelect} onRemove={onRemove} />
          ),
          { key: rowKey },
        )}
      </ul>
    </section>
  );
}
