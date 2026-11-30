import { Cell, createScope, If, For, onSetup, type SourceCell, useScopeContext } from "retend";
import type { JSX } from "retend/jsx-runtime";
import { useCurrentRoute, useRouter } from "retend/router";

import {
  connectOAuth,
  getCachedMarketplace,
  getPluginConnection,
  listInstalledPlugins,
  listMarketplaceOperations,
  listPluginSecrets,
  refreshMarketplace,
  type DesktopMarketplaceEntry,
  type DesktopMarketplaceOperation,
  type DesktopMarketplaceSnapshot,
  type DesktopMarketplaceUpdate,
  type DesktopPlugin,
} from "@/platform/desktopClient";
import { LOCAL_DEVICE, type DeviceId } from "@/platform/deviceScope";
import type { ExternalPopupHandle } from "@/platform/host";
import { onDesktopEvent, onDeviceEvent, onEventFrom } from "@/scopes/DesktopEventsScope";
import { useDevices, type DeviceChoice } from "@/scopes/DevicesScope";

/** One computer's plugin state: its own catalog snapshot, its installed index, its operations. */
export type DevicePluginState = ReturnType<typeof createDeviceState>;

/** One computer's copy of a curated listing, and what that computer has of it. */
export interface DeviceListing {
  device: DeviceId;
  /** "This computer" for this one, otherwise the computer's name. */
  name: string;
  kind: string | null;
  /** Reachable right now; an offline computer cannot be acted on. */
  online: boolean;
  /** That computer's catalog has been read, so `installed` can be trusted. Until then it is unknown. */
  ready: boolean;
  /** That computer's own copy of the listing; null when its catalog does not carry it. */
  entry: DesktopMarketplaceEntry | null;
  installed: boolean;
  /** The release that computer would move to, when one is waiting for approval. */
  update: DesktopMarketplaceUpdate | null;
  /** The version that computer's catalog knows.
   *
   * A managed install is never behind without an `update`, so this is the installed version then.
   */
  version: string | null;
}

/** The listing whose MCP connection dialog is open, and the computer it would be added to. */
export interface MarketplaceMcpTarget {
  entry: DesktopMarketplaceEntry;
  device: DeviceId;
}

/** The pairing plugin whose QR connection modal is open, and the computer it runs on. */
export interface PluginPairingTarget {
  pluginId: string;
  pluginName: string;
  device: DeviceId;
}

interface OAuthHandoffRequest {
  device: DeviceId;
  pluginId: string;
  popup: ExternalPopupHandle;
}

type PluginState = ReturnType<typeof usePluginStateValues>;
const PluginStateScope = createScope<PluginState>("PluginState");

const EMPTY_SNAPSHOT: DesktopMarketplaceSnapshot = { catalog: null };

/** What the Plugins view calls a computer: this one, or its name. */
export function deviceLabel(choices: DeviceChoice[], device: DeviceId) {
  if (device === LOCAL_DEVICE) return "This computer";
  return choices.find((choice) => choice.id === device)?.name ?? "another computer";
}

function pluginSearchText(plugin: DesktopPlugin) {
  return [
    plugin.name,
    plugin.version,
    plugin.description,
    plugin.id,
    ...plugin.actions.map((action) => action.name),
    ...plugin.actions.map((action) => action.description),
  ]
    .join(" ")
    .toLowerCase();
}

/**
 * Keeps the identity of entries whose content did not change, so their cards
 * and an open detail page are not rebuilt when another plugin's state changes.
 */
function shareUnchangedEntries(
  previous: DesktopMarketplaceSnapshot,
  next: DesktopMarketplaceSnapshot,
): DesktopMarketplaceSnapshot {
  if (!next.catalog) return next;
  const prior = new Map(previous.catalog?.entries.map((entry) => [entry.manifest.id, entry]));
  const entries = next.catalog.entries.map((entry) => {
    const old = prior.get(entry.manifest.id);
    return old && JSON.stringify(old) === JSON.stringify(entry) ? old : entry;
  });
  return { ...next, catalog: { ...next.catalog, entries } };
}

/** One computer's marketplace snapshot, installed index and operations, read and reloaded on
 * their own so a slow or unreachable computer never holds up the others.
 */
function createDeviceState(device: DeviceId, search: SourceCell<string>, alive: () => boolean) {
  const marketplace = Cell.source<DesktopMarketplaceSnapshot>(EMPTY_SNAPSHOT);
  const load = async (refresh: boolean) => {
    if (!alive()) return;
    try {
      const snapshot = await (refresh ? refreshMarketplace(device) : getCachedMarketplace(device));
      if (alive()) marketplace.set(shareUnchangedEntries(marketplace.get(), snapshot));
    } catch {
      if (alive()) {
        marketplace.set({ ...marketplace.get(), error: "Marketplace unavailable." });
      }
    }
  };
  // Loads run one at a time, so every response is newer than the one before it.
  let queue = Promise.resolve();
  const loadMarketplace = (refresh = false) => {
    queue = queue.then(() => load(refresh));
  };

  const updates = Cell.source(new Map<string, DesktopPlugin>());
  const pluginIndex = Cell.derivedAsync(() => listInstalledPlugins(device));
  const plugins = Cell.derivedAsync(async (get) => {
    const index = await get(pluginIndex);
    if (!index) throw get(pluginIndex.error) ?? new Error("Could not load plugins.");
    const overrides = get(updates);
    return index.plugins.map((plugin) => overrides.get(plugin.id) ?? plugin);
  });
  const searchablePlugins = Cell.derivedAsync(async (get) =>
    (await get(plugins)).map((plugin) => ({ plugin, text: pluginSearchText(plugin) })),
  );
  const filteredPlugins = Cell.derivedAsync(async (get) => {
    const query = get(search).trim().toLowerCase();
    if (!query) return get(plugins);
    return (await get(searchablePlugins))
      .filter((item) => item.text.includes(query))
      .map((item) => item.plugin);
  });
  const revalidatePlugins = () => {
    updates.set(new Map());
    pluginIndex.revalidate();
  };
  const applyPlugin = (plugin: DesktopPlugin) => {
    updates.set(new Map(updates.get()).set(plugin.id, plugin));
  };

  const baselineOperations = Cell.derivedAsync(() => listMarketplaceOperations(device));
  const operationUpdates = Cell.source(new Map<string, DesktopMarketplaceOperation>());
  // An unreachable computer reports no operations; its rows say it is offline instead. The
  // events that arrive while it is reachable carry anything still running.
  const operations = Cell.derivedAsync(async (get) => {
    const baseline = (await get(baselineOperations)) ?? [];
    const latest = get(operationUpdates);
    const known = new Set(baseline.map((operation) => operation.id));
    return [
      ...baseline.map((operation) => latest.get(operation.id) ?? operation),
      ...[...latest.values()].filter((operation) => !known.has(operation.id)),
    ];
  });
  const resyncOperations = () => {
    operationUpdates.set(new Map());
    baselineOperations.revalidate();
  };

  const reload = () => {
    resyncOperations();
    revalidatePlugins();
    // An operation rewrites the catalog's installation marks, so they are read again too.
    loadMarketplace();
  };
  const handleOperation = (operation: DesktopMarketplaceOperation) => {
    const updated = new Map(operationUpdates.get());
    updated.delete(operation.id);
    updated.set(operation.id, operation);
    if (updated.size > 100) updated.delete(updated.keys().next().value!);
    operationUpdates.set(updated);
    // Even a rejected install can have fetched a changed release. Read the
    // complete projection once the operation settles, including on failure.
    if (["succeeded", "failed", "cancelled"].includes(operation.status)) reload();
  };

  loadMarketplace();
  loadMarketplace(true);

  return {
    device,
    marketplace,
    plugins,
    filteredPlugins,
    operations,
    loadMarketplace,
    revalidatePlugins,
    applyPlugin,
    handleOperation,
    reload,
  };
}

interface DevicePluginEventsProps {
  state: DevicePluginState;
}

/** One paired computer's own events, while its socket is open. This computer's arrive through
 * `onDesktopEvent` and are wired where its state is made.
 */
function DevicePluginEvents(props: DevicePluginEventsProps) {
  const { state } = props;
  const device = Cell.source<DeviceId | null>(state.device);
  onDeviceEvent(device, "plugins.changed", () => state.reload());
  onDeviceEvent(device, "marketplace.operations", ({ operation }) =>
    state.handleOperation(operation),
  );
  onDeviceEvent(device, "connection.opened", () => state.reload());
  return [];
}

/** The plugin page's own path, naming the computer it acts on once that is not this one. */
function pluginPath(id: string, device: DeviceId) {
  const path = `/plugins/${encodeURIComponent(id)}`;
  return device === LOCAL_DEVICE ? path : `${path}?device=${encodeURIComponent(device)}`;
}

function usePluginStateValues() {
  const router = useRouter();
  const route = useCurrentRoute();
  const { choices } = useDevices();
  const search = Cell.source("");
  const libraryTab = Cell.source<"discover" | "installed">("discover");
  const discoverGroup = Cell.source<string | null>(null);
  // Keep plugin results in memory across routes, but do not awaken remote tunnels
  // when the person is using Chat, Connections, or Settings.
  const pluginPage = Cell.derived(() => route.get().path.startsWith("/plugins"));

  // This computer and the paired computers, in the order the device lists show them.
  const devices = Cell.derived(() => choices.get().filter((choice) => !choice.unpaired));
  const held = new Map<DeviceId, DevicePluginState>();
  const states = Cell.source<DevicePluginState[]>([]);
  const alive = { current: true };

  const sync = () => {
    const next = devices
      .get()
      .filter(
        (choice) =>
          choice.id === LOCAL_DEVICE ||
          held.has(choice.id) ||
          (pluginPage.get() && !choice.offline),
      )
      .map((choice) => {
        const existing = held.get(choice.id);
        if (existing) return existing;
        const created = createDeviceState(choice.id, search, () => alive.current);
        held.set(choice.id, created);
        return created;
      });
    // A computer that was unpaired keeps no state.
    for (const device of held.keys()) {
      if (!next.some((state) => state.device === device)) held.delete(device);
    }
    const current = states.get();
    if (current.length !== next.length || next.some((state, index) => current[index] !== state)) {
      states.set(next);
    }
  };

  const stateFor = (device: DeviceId) =>
    states.get().find((state) => state.device === device) ?? null;
  const local = () => stateFor(LOCAL_DEVICE);

  onSetup(() => () => {
    alive.current = false;
  });
  onSetup(() => devices.runAndListen(sync));
  pluginPage.listen((onPage) => {
    // A paired computer's events are only heard on the plugin page, and missed ones are not
    // replayed, so every state kept from an earlier visit is read again on return.
    if (onPage) {
      for (const [device, state] of held) {
        if (device !== LOCAL_DEVICE) state.reload();
        else if (state.marketplace.get().catalog === null) state.loadMarketplace(true);
      }
    }
    sync();
  });

  // This computer's own events. A paired computer's are handled by `DevicePluginEvents`, so they
  // are only heard while that computer's socket is open.
  onDesktopEvent("plugins.changed", () => local()?.revalidatePlugins());
  onDesktopEvent("marketplace.operations", ({ operation }) => local()?.handleOperation(operation));
  onDesktopEvent("resync", () => local()?.reload());
  onDesktopEvent("connection.opened", () => local()?.reload());

  const marketplace = Cell.derived(
    () => stateFor(LOCAL_DEVICE)?.marketplace.get() ?? EMPTY_SNAPSHOT,
  );
  const plugins = Cell.derivedAsync(async (get) => {
    const state = get(states).find((item) => item.device === LOCAL_DEVICE);
    if (!state) return [];
    const index = await get(state.plugins);
    if (!index) throw get(state.plugins.error) ?? new Error("Could not load plugins.");
    return index;
  });
  const retryMarketplace = () => local()?.loadMarketplace(true);
  const reloadDevice = (device: DeviceId) => stateFor(device)?.reload();

  /** What each computer's own snapshot says about `entry`, in device order. */
  const listings = (entry: DesktopMarketplaceEntry) =>
    Cell.derived((): DeviceListing[] => {
      const order = devices.get();
      return order.map((choice) => {
        const state = stateFor(choice.id);
        const catalog = state?.marketplace.get().catalog ?? null;
        const copy =
          catalog?.entries.find((item) => item.manifest.id === entry.manifest.id) ?? null;
        return {
          device: choice.id,
          name: deviceLabel(order, choice.id),
          kind: choice.kind ?? null,
          online: !choice.offline,
          ready: catalog !== null,
          entry: copy,
          installed: copy !== null && copy.installation !== "not_installed",
          update: copy?.update ?? null,
          version: copy?.manifest.version ?? null,
        };
      });
    });

  const selectedPluginId = Cell.derived(() => route.get().params.get("pluginId") ?? null);
  // `?device` picks the computer the page acts on. A computer that is not offered falls back to
  // this one, so a stale link still opens.
  const selectedDevice = Cell.derived<DeviceId>(() => {
    const wanted = route.get().query.get("device");
    if (wanted === null) return LOCAL_DEVICE;
    return devices.get().some((choice) => choice.id === wanted) ? wanted : LOCAL_DEVICE;
  });

  const selectedPlugin = Cell.derivedAsync(async (get) => {
    const id = get(selectedPluginId);
    if (!id) return null;
    const device = get(selectedDevice);
    const state = get(states).find((item) => item.device === device) ?? null;
    if (!state) return null;
    const index = await get(state.plugins);
    if (!index) throw get(state.plugins.error) ?? new Error("Could not load plugins.");
    return index.find((plugin) => plugin.id === id) ?? null;
  });
  const selectedMarketplaceEntry = Cell.derivedAsync(async (get) => {
    const id = get(selectedPluginId);
    return get(marketplace).catalog?.entries.find((entry) => entry.manifest.id === id) ?? null;
  });
  // Secrets belong to one computer, so they are read from the page's computer and only for a
  // WASM Plugin: an MCP connector keeps its credentials in its own settings.
  const selectedSecrets = Cell.derivedAsync(async (get) => {
    const id = get(selectedPluginId);
    if (!id) return null;
    const device = get(selectedDevice);
    const state = get(states).find((item) => item.device === device) ?? null;
    if (!state) return null;
    const index = await get(state.plugins);
    if (index?.find((plugin) => plugin.id === id)?.runtime !== "wasm") return null;
    return listPluginSecrets(state.device, id);
  });
  const connectionVersion = Cell.source(0);
  const bumpConnection = (pluginId?: string) => {
    if (pluginId === undefined || selectedPluginId.peek() === pluginId) {
      connectionVersion.set(connectionVersion.peek() + 1);
    }
  };
  onEventFrom(selectedDevice, "plugin.connection.updated", (event) => {
    bumpConnection(event.pluginId);
  });
  // Fetch connection status on demand for the plugin detail page only, shared by header and menu.
  const selectedConnection = Cell.derivedAsync(async (get, signal) => {
    get(connectionVersion);
    const current = await get(selectedPlugin);
    if (!current || current.runtime !== "wasm" || current.connection == null) return null;
    return getPluginConnection(get(selectedDevice), current.id, signal);
  });

  // Post-install OAuth lives on PluginScope so swapping MarketplaceDetail -> PluginDetail when
  // `plugins.changed` arrives does not abort the OAuth handoff and close the blank popup.
  const oauthConnect = Cell.task(
    async (request: OAuthHandoffRequest | null, signal: AbortSignal) => {
      if (request === null) return;
      try {
        await connectOAuth(request.device, request.pluginId, request.popup, signal);
        if (!signal.aborted) {
          bumpConnection(request.pluginId);
          reloadDevice(request.device);
        }
      } catch (error) {
        if (!signal.aborted) throw error;
      }
    },
  );
  const oauthConnectError = Cell.derived(() => oauthConnect.error.get()?.message ?? null);
  const startOAuthConnection = (device: DeviceId, pluginId: string, popup: ExternalPopupHandle) => {
    void oauthConnect.runWith({ device, pluginId, popup });
  };

  const open = (id: string, device: DeviceId = LOCAL_DEVICE) =>
    void router.navigate(pluginPath(id, device));

  return {
    devices,
    pluginPage,
    states,
    stateFor,
    listings,
    reloadDevice,
    marketplace,
    plugins,
    retryMarketplace,
    mcpConnect: Cell.source<MarketplaceMcpTarget | null>(null),
    pairingConnect: Cell.source<PluginPairingTarget | null>(null),
    startOAuthConnection,
    oauthConnectError,
    selectedPluginId,
    selectedDevice,
    selectedPlugin,
    selectedMarketplaceEntry,
    selectedSecrets,
    selectedConnection,
    search,
    libraryTab,
    discoverGroup,
    selectMarketplaceEntry: (entry: DesktopMarketplaceEntry) => open(entry.manifest.id),
    selectPlugin: (plugin: DesktopPlugin, device: DeviceId) => open(plugin.id, device),
    clearSelection: () => void router.navigate("/plugins"),
    revalidate: () => local()?.reload(),
    refreshSecrets: () => selectedSecrets.revalidate(),
    refreshConnection: () => bumpConnection(),
    applyPlugin: (plugin: DesktopPlugin) => stateFor(selectedDevice.get())?.applyPlugin(plugin),
  };
}

interface PluginStateProviderProps {
  children: JSX.Children;
}

export function PluginStateProvider(props: PluginStateProviderProps) {
  const { children } = props;
  const state = usePluginStateValues();
  return (
    <PluginStateScope.Provider value={state}>
      {children}
      {If(state.pluginPage, () =>
        For(state.states, (device) => <DevicePluginEvents state={device} />, { key: "device" }),
      )}
    </PluginStateScope.Provider>
  );
}

export function usePluginState() {
  return useScopeContext(PluginStateScope);
}
