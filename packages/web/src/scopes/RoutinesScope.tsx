import { Cell, createScope, onSetup, useScopeContext } from "retend";
import type { JSX } from "retend/jsx-runtime";
import { useCurrentRoute, useRouter } from "retend/router";

import {
  archiveRoutine,
  createRoutine,
  deleteRoutine,
  getAgentProviders,
  getRoutine,
  listRoutineEventSources,
  listRoutines,
  pauseRoutine,
  resumeRoutine,
  runRoutineNow,
  unarchiveRoutine,
  updateRoutine,
  type CreateRoutineInput,
  type UpdateRoutineInput,
} from "@/platform/desktopClient";
import type {
  EventSourceView,
  RoutineRecord,
  RoutineTab,
  TriggerInput,
} from "@/platform/desktopEvents";
import { LOCAL_DEVICE, refKey, type DeviceId } from "@/platform/deviceScope";
import { listIndexedRoutines } from "@/platform/remoteIndex";
import { onDesktopEvent } from "@/scopes/DesktopEventsScope";
import { createModelDiscoveryStore } from "@/scopes/modelDiscovery";
import { debounce, errorMessage } from "@/utils/misc";

const PAGE_SIZE = 50;
const MAX_PAGE_SIZE = 200;
const SEARCH_DEBOUNCE_MS = 180;
const REFRESH_DEBOUNCE_MS = 120;

/** One routine row in the list, carrying the computer it lives on. */
export interface RoutineItem {
  device: DeviceId;
  key: string;
  routine: RoutineRecord;
}

/** What the routine sheet is open for: creating a new routine or editing an existing one. */
export type RoutineSheetTarget =
  | { mode: "create"; device?: DeviceId }
  | { mode: "edit"; device: DeviceId; routine: RoutineRecord };

/** A trigger as held inside the routine sheet. `id` is set for persisted triggers. */
export interface SheetTrigger {
  key: string;
  id?: string;
  input: TriggerInput;
  summary: string;
  changed: boolean;
}

export interface RoutineEdit {
  fields: UpdateRoutineInput;
  triggers: SheetTrigger[];
}

export interface PendingRoutineDelete {
  device: DeviceId;
  routine: RoutineRecord;
}

interface LoadRoutinesOptions {
  reset?: boolean;
  silent?: boolean;
}

interface RoutineActionArgs {
  device: DeviceId;
  fn: () => Promise<RoutineRecord>;
  fallbackMessage: string;
}

interface RoutinesProviderProps {
  children: JSX.Children;
}

/** The Routines page in Settings. */
export const ROUTINES_PATH = "/settings/routines";

export function routinePath(id: string, device: DeviceId = LOCAL_DEVICE): string {
  const base = `${ROUTINES_PATH}/${encodeURIComponent(id)}`;
  if (device === LOCAL_DEVICE) return base;
  return `${base}?device=${encodeURIComponent(device)}`;
}

type RoutinesState = ReturnType<typeof createRoutinesState>;
const RoutinesScope = createScope<RoutinesState>("Routines");

function compareRoutineItems(a: RoutineItem, b: RoutineItem): number {
  if (a.routine.needsAttention !== b.routine.needsAttention) {
    return a.routine.needsAttention ? -1 : 1;
  }
  const updated = Date.parse(b.routine.updatedAt) - Date.parse(a.routine.updatedAt);
  if (updated !== 0) return updated;
  return b.key.localeCompare(a.key);
}

/** Providers and model discovery for one computer, for the routine sheet's model chooser. */
function createRoutineModelSource(device: DeviceId) {
  const revision = Cell.source(0);
  const modelDiscovery = createModelDiscoveryStore(device);
  const providers = Cell.derivedAsync(async (get, signal) => {
    get(revision);
    return await getAgentProviders(device, signal);
  });
  const refreshProviders = () => {
    modelDiscovery.invalidate();
    revision.set(revision.get() + 1);
  };
  return { providers, modelDiscovery, refreshProviders };
}

export type RoutineModelSource = ReturnType<typeof createRoutineModelSource>;

function createEventSourcesStore(device: DeviceId) {
  const sources = Cell.source<EventSourceView[]>([]);
  const error = Cell.source<string | null>(null);
  const load = Cell.task(async (_: null, signal: AbortSignal) => {
    try {
      const res = await listRoutineEventSources(device, signal);
      Cell.batch(() => {
        sources.set(res.sources);
        error.set(null);
      });
    } catch (err) {
      if (signal.aborted) return;
      error.set(errorMessage(err, "Could not load plugin events."));
    }
  });
  return {
    sources,
    loading: load.pending,
    error,
    refresh: () => void load.runWith(null),
  };
}

function createRoutinesState() {
  const router = useRouter();
  const route = useCurrentRoute();
  const tab = Cell.source<RoutineTab>("active");
  const search = Cell.source("");
  const routines = Cell.source<RoutineItem[]>([]);
  const hasMore = Cell.source(false);
  const loaded = Cell.source(false);
  const switching = Cell.source(false);
  const listError = Cell.source<string | null>(null);
  const actionError = Cell.source<string | null>(null);
  const sheet = Cell.source<RoutineSheetTarget | null>(null);
  const deleteTarget = Cell.source<PendingRoutineDelete | null>(null);
  const pageLimit = Cell.source(PAGE_SIZE);

  const modelSources = new Map<DeviceId, RoutineModelSource>();
  const eventSourcesCache = new Map<DeviceId, ReturnType<typeof createEventSourcesStore>>();

  const modelSourceFor = (device: DeviceId) => {
    let entry = modelSources.get(device);
    if (!entry) {
      entry = createRoutineModelSource(device);
      modelSources.set(device, entry);
    }
    return entry;
  };

  /** Load a computer's providers and model lists before the sheet asks, so its model chooser
   * opens already filled in. */
  const warmModels = async (device: DeviceId) => {
    const source = modelSourceFor(device);
    try {
      const { profiles } = await source.providers.get();
      for (const profile of profiles) {
        if (!profile.builtin || profile.configured)
          void source.modelDiscovery.models(profile.id).get();
      }
    } catch {
      // The chooser shows the failure when the sheet opens.
    }
  };

  const eventSourcesFor = (device: DeviceId) => {
    let entry = eventSourcesCache.get(device);
    if (!entry) {
      entry = createEventSourcesStore(device);
      eventSourcesCache.set(device, entry);
    }
    return entry;
  };

  const loadList = Cell.task(async (opts: LoadRoutinesOptions = {}, signal: AbortSignal) => {
    const currentTab = tab.peek();
    const query = search.peek().trim();
    const limit = Math.min(pageLimit.peek(), MAX_PAGE_SIZE);
    if (opts.reset && !opts.silent) {
      switching.set(true);
    }
    try {
      const [localRes, remoteRes] = await Promise.all([
        listRoutines(LOCAL_DEVICE, { tab: currentTab, q: query, limit, offset: 0 }, signal),
        listIndexedRoutines(currentTab, query, limit, 0, signal).catch(() => ({
          routines: [],
          total: 0,
          nextOffset: null,
        })),
      ]);
      const items: RoutineItem[] = [
        ...localRes.routines.map((routine) => ({
          device: LOCAL_DEVICE,
          key: refKey({ device: LOCAL_DEVICE, id: routine.id }),
          routine,
        })),
        ...remoteRes.routines.map((entry) => ({
          device: entry.device,
          key: refKey({ device: entry.device, id: entry.routine.id }),
          routine: entry.routine,
        })),
      ];
      items.sort(compareRoutineItems);
      Cell.batch(() => {
        routines.set(items);
        hasMore.set(localRes.nextOffset !== null || remoteRes.nextOffset !== null);
        loaded.set(true);
        switching.set(false);
        listError.set(null);
      });
    } catch (error) {
      if (signal.aborted) return;
      Cell.batch(() => {
        switching.set(false);
        listError.set(errorMessage(error, "Could not load routines."));
      });
    }
  });

  const loadMoreTask = Cell.task(async (_: null, signal: AbortSignal) => {
    const nextLimit = Math.min(pageLimit.peek() + PAGE_SIZE, MAX_PAGE_SIZE);
    pageLimit.set(nextLimit);
    await loadList.runWith({ silent: true });
    if (signal.aborted) return;
  });

  const refresh = () => {
    void loadList.runWith({ silent: loaded.peek() });
  };

  const debouncedRefresh = debounce(() => {
    void loadList.runWith({ silent: true });
  }, REFRESH_DEBOUNCE_MS);

  const debouncedSearch = debounce(() => {
    pageLimit.set(PAGE_SIZE);
    void loadList.runWith({ reset: true });
  }, SEARCH_DEBOUNCE_MS);

  const setTab = (next: RoutineTab) => {
    if (tab.peek() === next) return;
    Cell.batch(() => {
      tab.set(next);
      pageLimit.set(PAGE_SIZE);
    });
    void loadList.runWith({ reset: true });
  };

  const applyUpdatedRoutine = (device: DeviceId, updated: RoutineRecord) => {
    const key = refKey({ device, id: updated.id });
    const currentTab = tab.peek();
    const matchesTab =
      currentTab === "active"
        ? updated.state === "active" || updated.state === "paused"
        : updated.state === "archived";

    const currentList = routines.peek();
    const without = currentList.filter((item) => item.key !== key);
    const nextList = matchesTab
      ? [...without, { device, key, routine: updated }].sort(compareRoutineItems)
      : without;
    routines.set(nextList);

    const open = sheet.peek();
    if (open?.mode === "edit" && open.device === device && open.routine.id === updated.id) {
      sheet.set({ mode: "edit", device, routine: updated });
    }
  };

  const openCreate = (device: DeviceId = LOCAL_DEVICE) => {
    Cell.batch(() => {
      actionError.set(null);
      sheet.set({ mode: "create", device });
    });
  };

  const openEdit = (device: DeviceId, routine: RoutineRecord) => {
    Cell.batch(() => {
      actionError.set(null);
      sheet.set({ mode: "edit", device, routine });
    });
  };

  const openById = async (device: DeviceId, routineId: string) => {
    const existing = routines
      .peek()
      .find((item) => item.device === device && item.routine.id === routineId);
    if (existing) {
      sheet.set({ mode: "edit", device, routine: existing.routine });
      return;
    }
    try {
      const fetched = await getRoutine(device, routineId);
      sheet.set({ mode: "edit", device, routine: fetched });
    } catch (error) {
      actionError.set(errorMessage(error, "Could not open that routine."));
    }
  };

  const closeSheet = () => {
    sheet.set(null);
    // Keep the URL in sync if the sheet was opened via `/settings/routines/:routineId`.
    if (route.peek().path.startsWith(`${ROUTINES_PATH}/`)) {
      void router.navigate(ROUTINES_PATH);
    }
  };

  const create = async (device: DeviceId, input: CreateRoutineInput) => {
    actionError.set(null);
    const created = await createRoutine(device, input);
    applyUpdatedRoutine(device, created);
    closeSheet();
    return created;
  };

  const saveEdit = async (device: DeviceId, routine: RoutineRecord, edit: RoutineEdit) => {
    actionError.set(null);
    const keptIds = new Set(
      edit.triggers.flatMap((item) => (item.id === undefined ? [] : [item.id])),
    );
    const latest = await updateRoutine(device, routine.id, {
      ...edit.fields,
      addTriggers: edit.triggers.filter((item) => item.id === undefined).map((item) => item.input),
      updateTriggers: edit.triggers.flatMap((item) =>
        item.id !== undefined && item.changed ? [{ ...item.input, id: Number(item.id) }] : [],
      ),
      removeTriggerIds: routine.triggers
        .filter((trigger) => !keptIds.has(trigger.id))
        .map((trigger) => Number(trigger.id)),
    });
    applyUpdatedRoutine(device, latest);
    closeSheet();
    return latest;
  };

  const runActionTask = Cell.task(async (args: RoutineActionArgs) => {
    actionError.set(null);
    try {
      const updated = await args.fn();
      applyUpdatedRoutine(args.device, updated);
    } catch (error) {
      actionError.set(errorMessage(error, args.fallbackMessage));
    }
  });

  const runNow = (device: DeviceId, id: string) =>
    runActionTask.runWith({
      device,
      fn: () => runRoutineNow(device, id),
      fallbackMessage: "Could not start the routine.",
    });
  const pause = (device: DeviceId, id: string) =>
    runActionTask.runWith({
      device,
      fn: () => pauseRoutine(device, id),
      fallbackMessage: "Could not pause the routine.",
    });
  const resume = (device: DeviceId, id: string) =>
    runActionTask.runWith({
      device,
      fn: () => resumeRoutine(device, id),
      fallbackMessage: "Could not resume the routine.",
    });
  const archive = (device: DeviceId, id: string) =>
    runActionTask.runWith({
      device,
      fn: () => archiveRoutine(device, id),
      fallbackMessage: "Could not archive the routine.",
    });
  const unarchive = (device: DeviceId, id: string) =>
    runActionTask.runWith({
      device,
      fn: () => unarchiveRoutine(device, id),
      fallbackMessage: "Could not restore the routine.",
    });

  const requestDelete = (device: DeviceId, routine: RoutineRecord) => {
    deleteTarget.set({ device, routine });
  };
  const cancelDelete = () => deleteTarget.set(null);
  const confirmDelete = Cell.task(async () => {
    const target = deleteTarget.peek();
    if (!target) return;
    actionError.set(null);
    try {
      await deleteRoutine(target.device, target.routine.id);
      const key = refKey({ device: target.device, id: target.routine.id });
      routines.set(routines.peek().filter((item) => item.key !== key));
      const open = sheet.peek();
      if (
        open?.mode === "edit" &&
        open.device === target.device &&
        open.routine.id === target.routine.id
      ) {
        closeSheet();
      }
      deleteTarget.set(null);
    } catch (error) {
      actionError.set(errorMessage(error, "Could not delete the routine."));
    }
  });

  onDesktopEvent("routine.updated", ({ routineId, routine }) => {
    if (routine === null) {
      const key = refKey({ device: LOCAL_DEVICE, id: routineId });
      routines.set(routines.peek().filter((item) => item.key !== key));
      const open = sheet.peek();
      if (open?.mode === "edit" && open.device === LOCAL_DEVICE && open.routine.id === routineId) {
        closeSheet();
      }
    } else {
      applyUpdatedRoutine(LOCAL_DEVICE, routine);
    }
    debouncedRefresh();
  });
  onDesktopEvent("remote.routines", ({ device, reset, entries }) => {
    if (reset) {
      debouncedRefresh();
      return;
    }
    for (const entry of entries) {
      if (entry.routine === null) {
        const key = refKey({ device, id: entry.id });
        routines.set(routines.peek().filter((item) => item.key !== key));
        const open = sheet.peek();
        if (open?.mode === "edit" && open.device === device && open.routine.id === entry.id) {
          closeSheet();
        }
      } else {
        applyUpdatedRoutine(device, entry.routine);
      }
    }
    if (search.peek().trim() !== "") {
      debouncedRefresh();
    }
  });
  onDesktopEvent("remote.devices", () => debouncedRefresh());
  onDesktopEvent("connection.opened", () => debouncedRefresh());

  search.listen(() => debouncedSearch());

  onSetup(() => {
    void loadList.runWith({});
    void warmModels(LOCAL_DEVICE);
  });

  return {
    tab,
    setTab,
    search,
    routines,
    hasMore,
    loaded,
    switching,
    loading: loadList.pending,
    loadingMore: loadMoreTask.pending,
    listError,
    actionError,
    sheet,
    deleteTarget,
    deleting: confirmDelete.pending,
    refresh,
    loadMore: () => void loadMoreTask.runWith(null),
    openCreate,
    openEdit,
    openById,
    closeSheet,
    create,
    saveEdit,
    runNow,
    pause,
    resume,
    archive,
    unarchive,
    requestDelete,
    cancelDelete,
    confirmDelete: () => void confirmDelete.runWith(null),
    modelSourceFor,
    eventSourcesFor,
  };
}

export function RoutinesProvider(props: RoutinesProviderProps) {
  const { children } = props;
  const state = createRoutinesState();
  return <RoutinesScope.Provider value={state}>{children}</RoutinesScope.Provider>;
}

export function useRoutines() {
  return useScopeContext(RoutinesScope);
}
