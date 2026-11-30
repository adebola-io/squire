import { Cell, For, If } from "retend";
import { Button, EmptyScreen, FadeScroll } from "squire-ui";

import { DeviceIcon } from "@/components/ui/DeviceIcon/DeviceIcon";
import { LOCAL_DEVICE } from "@/platform/deviceScope";
import { useDevices } from "@/scopes/DevicesScope";
import { deviceLabel, usePluginState, type DevicePluginState } from "@/scopes/PluginScope";
import { pluralize } from "@/utils/misc";

import { AddPluginButton } from "./AddPluginButton";
import { PluginCard } from "./PluginCard";

import classes from "./Plugins.module.css";

interface InstalledDeviceGroupProps {
  state: DevicePluginState;
}

/** One computer's installed plugins, under its name. */
function InstalledDeviceGroup(props: InstalledDeviceGroupProps) {
  const { state } = props;
  const { devices, search } = usePluginState();
  const { multiple } = useDevices();
  const choice = Cell.derived(() => devices.get().find((item) => item.id === state.device) ?? null);
  const name = Cell.derived(() => deviceLabel(devices.get(), state.device));
  const count = Cell.derivedAsync(async (get) => ((await get(state.filteredPlugins)) ?? []).length);
  const countLabel = Cell.derivedAsync(async (get) =>
    pluralize(await get(count), "plugin", "plugins"),
  );
  const filled = Cell.derivedAsync(
    async (get) => ((await get(state.filteredPlugins)) ?? []).length > 0,
  );
  const offline = Cell.derived(() => choice.get()?.offline ?? false);
  const failure = Cell.derived(() => state.plugins.error.get()?.message ?? null);
  const note = Cell.derived(() => {
    const computer = name.get();
    if (offline.get()) return `${computer} is offline.`;
    const error = failure.get();
    if (error) return error;
    return search.get().trim() ? "No plugins match your search." : "No plugins installed.";
  });
  // A computer with nothing matching a search is left out; with no search it still shows, so
  // every computer is accounted for.
  const visible = Cell.derivedAsync(async (get) => (await get(filled)) || !get(search).trim());

  return If(visible, () => (
    <section data-device={state.device} class={classes.installedDeviceGroup}>
      {If(multiple, () => (
        <header class={classes.installedDeviceHeader}>
          <h2 title={name} class={classes.installedDeviceName}>
            {If(choice, {
              true: (current) => <DeviceIcon kind={current.kind} />,
              false: () => <DeviceIcon kind={null} />,
            })}
            {name}
          </h2>
          <span class={classes.installedDeviceCount}>{countLabel}</span>
        </header>
      ))}
      {If(filled, {
        true: () => (
          <ul class={classes.pluginGrid}>
            {For(
              state.filteredPlugins,
              (plugin) => (
                <PluginCard plugin={plugin} device={state.device} />
              ),
              { key: (plugin) => `${plugin.id}|${plugin.version ?? ""}|${plugin.enabled}` },
            )}
          </ul>
        ),
        false: () => <p class={classes.installedDeviceNote}>{note}</p>,
      })}
    </section>
  ));
}

export function MarketplaceInstalled() {
  const { states, search, revalidate, stateFor } = usePluginState();
  const hasPlugins = Cell.derivedAsync(async (get) => {
    for (const state of get(states)) {
      const plugins = await get(state.plugins);
      if (plugins && plugins.length > 0) return true;
    }
    return false;
  });
  // This computer's failure keeps the whole tab's retry; another computer's is reported in its
  // own group.
  const error = Cell.derived(() => stateFor(LOCAL_DEVICE)?.plugins.error.get()?.message ?? null);
  const searching = Cell.derived(() => search.get().trim().length > 0);

  return (
    <div class={classes.marketplaceResults}>
      {If(error, (message) => (
        <div role="alert" class={classes.error}>
          <p>{message}</p>
          <Button variant="outline" type="button" onClick={revalidate}>
            Retry
          </Button>
        </div>
      ))}
      {If(hasPlugins, {
        true: () => (
          <FadeScroll>
            <div class={classes.installedDeviceGroups}>
              {For(
                states,
                (state) => (
                  <InstalledDeviceGroup state={state} />
                ),
                { key: "device" },
              )}
            </div>
          </FadeScroll>
        ),
        false: () => (
          <div class={classes.emptyPlugins}>
            {If(searching, {
              true: () => (
                <div class={classes.filteredEmpty}>
                  <p>No plugins match your search.</p>
                  <button type="button" onClick={() => search.set("")}>
                    Clear search
                  </button>
                </div>
              ),
              false: () => (
                <>
                  <EmptyScreen icon="plugin" text="No plugins installed." />
                  <AddPluginButton label="Add plugin" />
                </>
              ),
            })}
          </div>
        ),
      })}
    </div>
  );
}
