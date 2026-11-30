import { Cell, onSetup } from "retend";

import {
  discoverModels,
  saveModelPrefs,
  type CommonCapabilities,
  type ModelInfo,
  type ModelMetadata,
  type ModelPrefs,
} from "@/platform/desktopClient";
import type { DeviceId } from "@/platform/deviceScope";
import { debounce } from "@/utils/misc";

export type { CommonCapabilities } from "@/platform/desktopClient";

const PAGE_SIZE = 50;
const SEARCH_DELAY_MS = 250;

export type ModelPages = ReturnType<typeof useModelPages>;

function mergeRows(current: ModelInfo[], incoming: ModelInfo[]) {
  const byId = new Map(current.map((model) => [model.id, model] as const));
  for (const model of incoming) byId.set(model.id, model);
  return [...byId.values()].sort((left, right) => left.id.localeCompare(right.id));
}

/**
 * Load model pages with server-side search. Cancel superseded requests, ignore late responses,
 * and abort pending work on unmount.
 */
export function useModelPages(
  device: Cell<DeviceId>,
  profileId: string,
  include: Cell<string | null>,
) {
  const rows = Cell.source<ModelInfo[]>([]);
  const total = Cell.source(0);
  const common = Cell.source<CommonCapabilities>({ tools: false, vision: false });
  const search = Cell.source("");
  const cursor = Cell.source<string | null>(null);
  const hasMore = Cell.derived(() => cursor.get() !== null);
  const request = Cell.source({
    q: "",
    include: include.get(),
    refresh: false,
    after: null as string | null,
    revision: 0,
  });

  // Another computer's models start from its own first page rather than this one's cursor.
  let shownDevice: DeviceId | null = null;

  /** Fetch the first page or the page after a cursor. */
  const pageRequest = Cell.derivedAsync(async (get, signal) => {
    const target = get(device);
    const switched = target !== shownDevice;
    shownDevice = target;
    const { q, include: included, refresh, after } = get(request);
    const first = switched || after === null;
    const page = await discoverModels(
      target,
      profileId,
      signal,
      first ? { q, limit: PAGE_SIZE, include: included, refresh } : { q, limit: PAGE_SIZE, after },
    );
    if (signal.aborted) return;
    rows.set(mergeRows(first ? [] : rows.peek(), page.models));
    // Retain the unfiltered total while search responses report only matching models.
    if (first && q === "") total.set(page.total ?? page.models.length);
    if (first) common.set(page.common ?? { tools: false, vision: false });
    cursor.set(page.nextCursor ?? null);
  });
  const pending = Cell.derived(() => pageRequest.pending.get() && request.get().after === null);
  const loadingMore = Cell.derived(() => pageRequest.pending.get() && request.get().after !== null);
  const fetchPage = (refresh: boolean, after: string | null = null) => {
    request.set({
      q: search.get().trim(),
      include: include.get(),
      refresh,
      after,
      revision: request.get().revision + 1,
    });
  };

  // Fetch a deep-linked model separately if it is absent from the loaded pages.
  const ensureIncluded = async (id: string | null) => {
    if (!id || pending.get() || rows.get().some((model) => model.id === id)) return;
    try {
      const page = await discoverModels(device.peek(), profileId, undefined, {
        q: id,
        limit: PAGE_SIZE,
      });
      const exact = page.models.filter((model) => model.id === id);
      if (exact.length > 0) rows.set(mergeRows(rows.get(), exact));
    } catch {
      // The dialog opens on defaults; the list's own error says why.
    }
  };

  const debouncedSearch = debounce(() => fetchPage(false), SEARCH_DELAY_MS);
  search.listen(debouncedSearch);
  include.listen((id) => void ensureIncluded(id));
  // Only the initial load participates in Await. Keep existing rows mounted during later
  // requests; the async cell handles status and cancellation.
  const initialRequest = pageRequest.peek();
  const initialLoad = Cell.derivedAsync(async () => {
    await initialRequest;
    return true;
  });
  onSetup(() => () => debouncedSearch.cancel());

  return {
    initialLoad,
    rows,
    total,
    common,
    hasMore,
    pending,
    loadingMore,
    error: pageRequest.error,
    search,
    refresh: () => fetchPage(true),
    loadMore: () => {
      const after = cursor.get();
      if (after !== null && !loadingMore.get() && !pending.get()) fetchPage(false, after);
    },
    patch: (model: ModelInfo) => rows.set(mergeRows(rows.get(), [model])),
  };
}

export const DEFAULT_METADATA: ModelMetadata = {
  contextWindow: 131072,
  maxOutput: 8192,
  tools: true,
  vision: false,
  reasoningStyle: "native",
  inputPrice: null,
  outputPrice: null,
};

const DEFAULT_PREFS: ModelPrefs = {
  hidden: false,
  alias: null,
  nativeOptions: {},
  metadata: null,
};

/** Editable default record for an unlisted model ID. */
export function blankModel(id: string): ModelInfo {
  return { id, metadata: { ...DEFAULT_METADATA }, prefs: { ...DEFAULT_PREFS } };
}

export interface SwitchChange {
  hidden?: boolean;
  tools?: boolean;
  vision?: boolean;
}

/**
 * Save a toggle from persisted model values, excluding unsaved form fields. Capability changes
 * create metadata overrides; visibility changes preserve catalog metadata.
 */
export async function saveSwitch(
  device: DeviceId,
  profileId: string,
  model: ModelInfo,
  change: SwitchChange,
): Promise<ModelInfo> {
  const capabilityChanged = change.tools !== undefined || change.vision !== undefined;
  const metadata: ModelMetadata = {
    ...model.metadata,
    tools: change.tools ?? model.metadata.tools,
    vision: change.vision ?? model.metadata.vision,
  };
  const prefs: ModelPrefs = {
    ...model.prefs,
    hidden: change.hidden ?? model.prefs.hidden,
    metadata: capabilityChanged ? metadata : model.prefs.metadata,
  };
  await saveModelPrefs(device, { profileId, modelId: model.id }, prefs);
  return { ...model, prefs, metadata: capabilityChanged ? metadata : model.metadata };
}

/** Compact token count with at most one decimal place and no trailing `.0`. */
export function formatTokens(count: number) {
  if (count >= 1_000_000) return `${Math.round(count / 100_000) / 10}M`;
  if (count >= 10_000) return `${Math.round(count / 1000)}K`;
  return count.toLocaleString();
}

/** Model alias, catalog name, or ID, in that order. */
export function modelName(model: ModelInfo) {
  return model.prefs.alias ?? model.metadata.name ?? model.id;
}
