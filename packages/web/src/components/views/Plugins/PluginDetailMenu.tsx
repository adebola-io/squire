import { Menu } from "innate-ui";
import { Cell, For, If, type AsyncCell, type SourceCell } from "retend";
import { Icon } from "squire-ui";

import { ConfirmDeleteDialog } from "@/components/ui/ConfirmDeleteDialog/ConfirmDeleteDialog";
import { DeviceIcon } from "@/components/ui/DeviceIcon/DeviceIcon";
import { ErrorToast } from "@/components/ui/ErrorToast";
import {
  OptionsMenuContent,
  OptionsMenuItem,
  OptionsMenuSeparator,
  OptionsMenuSubTrigger,
} from "@/components/ui/OptionsMenu";
import {
  connectOAuth,
  deletePlugin,
  disconnectPluginConnection,
  setPluginActionEnabled,
  setPluginEnabled,
  reauthorizeMcp,
  type DesktopPlugin,
} from "@/platform/desktopClient";
import { LOCAL_DEVICE, type DeviceId } from "@/platform/deviceScope";
import { openExternalPopup } from "@/platform/host";
import { deviceLabel, usePluginState } from "@/scopes/PluginScope";
import { useDerivedSync } from "@/utils/cells";

import classes from "./Plugins.module.css";

interface PluginDetailMenuProps {
  plugin: AsyncCell<DesktopPlugin | null>;
  onDelete: () => void;
  onPluginUpdated: (plugin: DesktopPlugin) => void;
  onRevalidate: () => void;
}

/** A computer that has the plugin, as the Delete menu lists it. */
export interface Holder {
  device: DeviceId;
  /** "This computer" for this one, otherwise its name. */
  name: string;
  kind: string | null;
}

/** What is about to be deleted, and from where. */
export interface DeleteTarget {
  id: string;
  name: string;
  holder: Holder;
}

/** A submenu row: "Delete on this computer", "Delete on squire-dev". */
export const deleteOn = (holder: Holder) =>
  `Delete on ${holder.device === LOCAL_DEVICE ? "this computer" : holder.name}`;

/**
 * The reachable computers whose installed index lists `pluginId`, in device order.
 * Computers that are offline or whose index failed to load are skipped: nothing can be deleted
 * from them right now, and one unreachable computer must not block deleting from the others.
 */
export function usePluginHolders(pluginId: AsyncCell<string | null> | string) {
  const { devices, states, stateFor } = usePluginState();
  return Cell.derivedAsync(async (get): Promise<Holder[]> => {
    const id = typeof pluginId === "string" ? pluginId : await get(pluginId);
    if (id === null) return [];
    get(states);
    const choices = get(devices);
    const found: Holder[] = [];
    for (const choice of choices) {
      if (choice.offline) continue;
      const state = stateFor(choice.id);
      if (state === null) continue;
      let installed: DesktopPlugin[] | undefined;
      try {
        installed = await get(state.plugins);
      } catch {
        continue;
      }
      if (!installed?.some((item) => item.id === id)) continue;
      found.push({
        device: choice.id,
        name: deviceLabel(choices, choice.id),
        kind: choice.kind ?? null,
      });
    }
    return found;
  });
}

/** Shared plugin-deletion state and confirmation handlers for detail and marketplace menus. */
export function usePluginDelete(
  menuOpen: SourceCell<boolean>,
  onDeleted?: (device: DeviceId) => void,
) {
  const { reloadDevice } = usePluginState();
  const open = Cell.source(false);
  const target = Cell.source<DeleteTarget | null>(null);
  const task = Cell.task(async (chosen: DeleteTarget): Promise<boolean> => {
    const { device } = chosen.holder;
    await deletePlugin(device, chosen.id);
    menuOpen.set(false);
    onDeleted?.(device);
    reloadDevice(device);
    return true;
  });
  const pluginName = Cell.derived(() => target.get()?.name ?? null);
  const deviceName = Cell.derived(() => {
    const current = target.get();
    if (current === null) return null;
    return current.holder.device === LOCAL_DEVICE ? "this computer" : current.holder.name;
  });
  const error = Cell.derived(() => task.error.get()?.message ?? null);
  const prompt = (next: DeleteTarget) => {
    Cell.batch(() => {
      menuOpen.set(false);
      task.error.set(null);
      target.set(next);
      open.set(true);
    });
  };
  const cancel = () => {
    if (!task.pending.get()) open.set(false);
  };
  const confirm = async () => {
    const current = target.get();
    if (current === null || task.pending.get()) return;
    if (await task.runWith(current)) open.set(false);
  };
  return { open, pluginName, deviceName, busy: task.pending, error, prompt, cancel, confirm };
}

interface PluginDeleteDialogProps {
  del: ReturnType<typeof usePluginDelete>;
}

/** Shared delete-confirmation dialog for plugin menus. */
export function PluginDeleteDialog(props: PluginDeleteDialogProps) {
  const { del } = props;
  const dialogId = `delete-plugin-${crypto.randomUUID()}`;
  const message = Cell.derived(() => {
    const name = del.pluginName.get();
    if (name === null) return "";
    const where = del.deviceName.get();
    return where
      ? `This will remove ${name} from ${where} and clear its stored data there.`
      : `This will remove ${name} and clear its stored data.`;
  });
  const handleConfirm = () => void del.confirm();

  return (
    <ConfirmDeleteDialog
      id={dialogId}
      open={del.open}
      title="Delete this plugin?"
      message={message}
      busy={del.busy}
      error={del.error}
      onOpenChange={(next) => del.open.set(next)}
      onCancel={del.cancel}
      onConfirm={handleConfirm}
    />
  );
}

/** Shared per-computer "Delete on …" menu rows. */
export function renderDeleteHolderItems(
  holders: AsyncCell<Holder[]>,
  disabled: Cell<boolean>,
  onSelect: (holder: Holder) => void,
) {
  return For(
    holders,
    (holder) => (
      <OptionsMenuItem
        tone="danger"
        textValue={holder.name}
        disabled={disabled}
        onClick={() => onSelect(holder)}
      >
        <Menu.Item.Start>
          <DeviceIcon kind={holder.kind} />
        </Menu.Item.Start>
        {deleteOn(holder)}
      </OptionsMenuItem>
    ),
    { key: "device" },
  );
}

function usePluginDetailMenu(props: PluginDetailMenuProps) {
  const { plugin, onDelete, onPluginUpdated, onRevalidate } = props;
  const menuOpen = Cell.source(false);
  // Everything here acts on the computer the page names, not on this one, except Delete, which
  // can remove the plugin from any computer that has it.
  const { selectedDevice, selectedConnection, refreshConnection, pairingConnect } =
    usePluginState();
  const pluginId = Cell.derivedAsync(async (get) => (await get(plugin))?.id ?? null);
  const holders = usePluginHolders(pluginId);
  const many = Cell.derivedAsync(async (get) => (await get(holders)).length > 1);
  const connected = Cell.derivedAsync(
    async (get) => (await get(selectedConnection))?.state === "connected",
  );
  const del = usePluginDelete(menuOpen, (device) => {
    if (device === selectedDevice.get()) onDelete();
  });
  const action = Cell.task(async (run: (signal: AbortSignal) => Promise<void>, signal) => {
    await run(signal);
  });
  const disabled = Cell.derived(() => action.pending.get() || del.busy.get());
  const error = Cell.derived(() => action.error.get()?.message ?? del.error.get() ?? null);
  const runAction = (fn: (current: DesktopPlugin, signal: AbortSignal) => Promise<void>) => {
    if (disabled.get()) return;
    void action.runWith(async (signal) => {
      const current = await plugin.get();
      if (current !== null) await fn(current, signal);
    });
  };

  const enabledLabel = Cell.derivedAsync(async (get) =>
    (await get(plugin))?.enabled ? "Disable" : "Enable",
  );
  const authorizable = Cell.derivedAsync(async (get) => {
    const current = await get(plugin);
    return current
      ? current.runtime === "wasm"
        ? current.connection != null
        : current.oauth
      : false;
  });
  const authorizeLabel = Cell.derivedAsync(async (get) =>
    (await get(plugin))?.runtime === "wasm"
      ? (await get(connected))
        ? "Reconnect"
        : "Connect"
      : "Authorize",
  );
  const isPairingPlugin = Cell.derivedAsync(async (get) => {
    const current = await get(plugin);
    return current?.runtime === "wasm" && current.connection === "pairing";
  });
  const pairingFlag = useDerivedSync(isPairingPlugin);

  const onToggleEnabled = () =>
    runAction(async (current) => {
      const updated = await setPluginEnabled(selectedDevice.get(), current.id, !current.enabled);
      menuOpen.set(false);
      // The response is the updated plugin; apply it instead of refetching the index.
      onPluginUpdated(updated);
    });

  const onAuthorize = () => {
    if (disabled.get()) return;
    // Open the popup synchronously from the click, then navigate it when the authorization URL returns.
    const popup = pairingFlag.peek() === true ? null : openExternalPopup("_blank");
    void action.runWith(async (signal) => {
      try {
        const current = await plugin.get();
        if (current === null) {
          popup?.close();
          return;
        }
        if (current.runtime === "wasm" && current.connection === "pairing") {
          popup?.close();
          menuOpen.set(false);
          pairingConnect.set({
            device: selectedDevice.get(),
            pluginId: current.id,
            pluginName: current.name,
          });
          return;
        }
        if (!popup) throw new Error("Allow pop-ups to authorize this Plugin.");
        const device = selectedDevice.get();
        if (current.runtime === "wasm") {
          await connectOAuth(device, current.id, popup, signal);
          refreshConnection();
        } else {
          await reauthorizeMcp(device, current.id, popup, signal);
        }
        menuOpen.set(false);
        onRevalidate();
      } catch (err) {
        popup?.close();
        throw err;
      }
    });
  };

  const onDisconnect = () =>
    runAction(async (current) => {
      await disconnectPluginConnection(selectedDevice.get(), current.id);
      refreshConnection();
      menuOpen.set(false);
      onRevalidate();
    });

  const onDisableWriteActions = () =>
    runAction(async (current) => {
      const device = selectedDevice.get();
      await Promise.all(
        current.actions
          .filter((a) => a.mutative && a.enabled)
          .map((a) => setPluginActionEnabled(device, current.id, a.name, false)),
      );
      menuOpen.set(false);
      onRevalidate();
    });

  /** Delete from the one computer that has it, or from the one chosen in the submenu. */
  const onRunDelete = async (holder?: Holder) => {
    if (disabled.get()) return;
    const all = await holders.get();
    const chosen = holder ?? all.find((item) => item.device === selectedDevice.get()) ?? all[0];
    const current = await plugin.get();
    if (chosen !== undefined && current !== null)
      del.prompt({ id: current.id, name: current.name, holder: chosen });
  };

  return {
    menuOpen,
    enabledLabel,
    authorizable,
    authorizeLabel,
    connected,
    disabled,
    error,
    holders,
    many,
    del,
    onToggleEnabled,
    onAuthorize,
    onDisconnect,
    onDisableWriteActions,
    onDelete: onRunDelete,
  };
}

export function PluginDetailMenu(props: PluginDetailMenuProps) {
  const { plugin, onDelete, onPluginUpdated, onRevalidate } = props;
  const menu = usePluginDetailMenu({ plugin, onDelete, onPluginUpdated, onRevalidate });

  return (
    <>
      <div class={classes.detailMenu}>
        <Menu align="end" open={menu.menuOpen} onOpenChange={(next) => menu.menuOpen.set(next)}>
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
            <OptionsMenuItem disabled={menu.disabled} onClick={menu.onToggleEnabled}>
              {menu.enabledLabel}
            </OptionsMenuItem>
            {If(menu.authorizable, () => (
              <OptionsMenuItem disabled={menu.disabled} onClick={menu.onAuthorize}>
                {menu.authorizeLabel}
              </OptionsMenuItem>
            ))}
            {If(menu.connected, () => (
              <OptionsMenuItem disabled={menu.disabled} onClick={menu.onDisconnect}>
                Disconnect
              </OptionsMenuItem>
            ))}
            <OptionsMenuItem disabled={menu.disabled} onClick={menu.onDisableWriteActions}>
              Disable all write actions
            </OptionsMenuItem>
            <OptionsMenuSeparator />
            {If(menu.many, {
              true: () => (
                <Menu.Sub>
                  <OptionsMenuSubTrigger
                    textValue="Delete"
                    data-tone="danger"
                    disabled={menu.disabled}
                  >
                    Delete
                  </OptionsMenuSubTrigger>
                  <OptionsMenuContent aria-label="Delete from">
                    {renderDeleteHolderItems(
                      menu.holders,
                      menu.disabled,
                      (holder) => void menu.onDelete(holder),
                    )}
                  </OptionsMenuContent>
                </Menu.Sub>
              ),
              false: () => (
                <OptionsMenuItem
                  tone="danger"
                  disabled={menu.disabled}
                  onClick={() => void menu.onDelete()}
                >
                  Delete
                </OptionsMenuItem>
              ),
            })}
          </OptionsMenuContent>
        </Menu>
        {/* The menu closes on a choice, so what went wrong is toasted instead. */}
        <ErrorToast error={menu.error} />
      </div>
      <PluginDeleteDialog del={menu.del} />
    </>
  );
}
