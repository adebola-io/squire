import { Menu } from "innate-ui";
import { Cell, If } from "retend";
import { Icon } from "squire-ui";

import { OptionsMenuContent } from "@/components/ui/OptionsMenu";
import type { DesktopMarketplaceEntry } from "@/platform/desktopClient";

import {
  PluginDeleteDialog,
  renderDeleteHolderItems,
  usePluginDelete,
  usePluginHolders,
  type Holder,
} from "./PluginDetailMenu";

import classes from "./Plugins.module.css";

interface MarketplaceDeleteMenuProps {
  entry: DesktopMarketplaceEntry;
}

/**
 * Three-dot delete menu for a listing page when the plugin is installed on other computers
 * (and not on this one). Hidden when no reachable computer has it installed.
 */
export function MarketplaceDeleteMenu(props: MarketplaceDeleteMenuProps) {
  const { entry } = props;
  const menuOpen = Cell.source(false);
  const del = usePluginDelete(menuOpen);
  const holders = usePluginHolders(entry.manifest.id);
  const hasHolders = Cell.derivedAsync(async (get) => (await get(holders)).length > 0);
  const handleSelectHolder = (holder: Holder) => {
    if (!del.busy.get()) del.prompt({ id: entry.manifest.id, name: entry.manifest.name, holder });
  };

  return (
    <>
      {If(hasHolders, () => (
        <div class={classes.detailMenu}>
          <Menu align="end" open={menuOpen} onOpenChange={(next) => menuOpen.set(next)}>
            <Menu.Trigger>
              <button
                type="button"
                title="Plugin actions"
                aria-label="Plugin actions"
                class={classes.detailMenuButton}
              >
                <Icon name="threeDots" aria-hidden="true" />
              </button>
            </Menu.Trigger>
            <OptionsMenuContent aria-label="Plugin actions">
              {renderDeleteHolderItems(holders, del.busy, handleSelectHolder)}
            </OptionsMenuContent>
          </Menu>
        </div>
      ))}
      <PluginDeleteDialog del={del} />
    </>
  );
}
