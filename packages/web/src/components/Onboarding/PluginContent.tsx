import { Await, Cell, For } from "retend";
import { Button } from "squire-ui";

import { ErrorToast } from "@/components/ui/ErrorToast";
import { MarketplaceMcpDialogHost } from "@/components/views/Plugins/MarketplaceMcpConnect";
import { usePluginState } from "@/scopes/PluginScope";

import { PluginMarketplaceSection } from "./PluginMarketplaceSection";
import { InstalledChip } from "./PluginRows";

import classes from "./Onboarding.module.css";

interface PluginProps {
  finish: () => void;
  /** Whether completion is being saved. */
  finishing: Cell<boolean>;
}

/** Installed chips wrap to their natural height as plugins are loaded or added. */
function InstalledPluginsSection() {
  const { plugins } = usePluginState();
  return (
    <>
      <p class={classes.label}>Installed</p>
      <div class={classes.chipsSlot}>
        <Await
          fallback={
            <div role="status" aria-label="Loading installed plugins" class={classes.chipsSkeleton}>
              <span class={classes.skeletonChip} />
              <span class={classes.skeletonChip} />
              <span class={classes.skeletonChip} />
            </div>
          }
        >
          <div class={classes.chips}>
            {For(plugins, (plugin) => (
              <InstalledChip plugin={plugin} />
            ))}
          </div>
        </Await>
        <ErrorToast error={plugins.error} />
      </div>
    </>
  );
}

/** The installed section grows; the suggestions list uses the remaining dialog space. */
export function PluginContent(props: PluginProps) {
  const { finish, finishing } = props;
  return (
    <>
      <h1>Plugins</h1>
      <InstalledPluginsSection />
      <PluginMarketplaceSection />
      <div class={classes.actions}>
        <Button variant="outline" disabled={finishing} onClick={finish}>
          Skip
        </Button>
        <Button loading={finishing} onClick={finish}>
          Done
        </Button>
      </div>
      <MarketplaceMcpDialogHost />
    </>
  );
}
