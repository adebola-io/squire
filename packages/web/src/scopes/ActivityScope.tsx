import {
  Cell,
  createScope,
  onSetup,
  useScopeContext,
  type AsyncCell,
  type SourceCell,
} from "retend";
import type { JSX } from "retend/jsx-runtime";
import { useCurrentRoute } from "retend/router";

import { listAllConnectionThreads } from "@/platform/desktopClient";
import { LOCAL_DEVICE, type DeviceId } from "@/platform/deviceScope";
import { listIndexedThreads } from "@/platform/remoteIndex";
import { onDesktopEvent } from "@/scopes/DesktopEventsScope";
import { mergeRecent } from "@/utils/mergeRecent";
import { debounce, delay } from "@/utils/misc";

/** The two reads the list merges: this computer's threads, and the index of every computer's. */
export type ThreadSource = "local" | "indexed";

export interface Thread {
  /** The computer the thread lives on, and which one answers for its calls. */
  device: DeviceId;
  cursorId: string;
  id: string;
  startedAt: string;
  lastActivityAt: string;
  title: string;
  client: string;
  errorCount: number;
  entryCount: number;
  /** Client-local, monotonic expiry; null means no observed/inferred work. */
  workingUntil: number | null;
}

interface ServerThread extends Omit<Thread, "device" | "workingUntil"> {
  workingRemainingMs: number | null;
}

interface ServerThreadPage {
  threads: ServerThread[];
  total: number;
}

interface LoadedThreads {
  threads: Thread[];
  total: number;
}

interface SourceRows extends LoadedThreads {
  exhausted: boolean;
}

export interface ThreadPage extends LoadedThreads {
  /** The source whose next page unblocks more rows, or null when neither can add one. */
  loadMore: ThreadSource | null;
}

interface ActivityCtx {
  threads: AsyncCell<ThreadPage>;
  search: SourceCell<string>;
  query: AsyncCell<string>;
  loadMore: (source: ThreadSource) => void;
  refresh: () => void;
}

interface ActivityProviderProps {
  children: JSX.Children;
}

const ActivityScope = createScope<ActivityCtx>("Activity");

const SEARCH_DELAY_MS = 200;
export const CONNECTION_PAGE_SIZE = 20;
export const MAX_CONNECTION_ROWS = 1000;

/** Thread IDs are only unique on their own computer, so a row is keyed by both. */
export const threadKey = (thread: Thread) => `${thread.device}/${thread.id}`;

const EMPTY_SOURCE: SourceRows = { threads: [], total: 0, exhausted: true };

/** Cached thread source that fetches only while the Connections view is active. */
function createThreadSource(
  limit: SourceCell<number>,
  query: AsyncCell<string>,
  active: Cell<boolean>,
  load: (
    requested: number,
    searched: string,
    receivedAt: number,
    signal: AbortSignal,
  ) => Promise<LoadedThreads>,
) {
  let cached = EMPTY_SOURCE;
  return Cell.derivedAsync(async (get, signal): Promise<SourceRows> => {
    if (!get(active)) return cached;
    const requested = get(limit);
    const searched = await get(query);
    // Anchor to the request start, not the skewable wall clock. Network delay
    // can only shorten an inferred display, never resurrect expired work.
    const page = await load(requested, searched, performance.now(), signal);
    if (signal.aborted) return cached;
    cached = {
      threads: page.threads,
      total: page.total,
      exhausted: page.threads.length >= page.total || page.threads.length >= MAX_CONNECTION_ROWS,
    };
    return cached;
  });
}

function useActivityState(): ActivityCtx {
  const route = useCurrentRoute();
  const search = Cell.source("");
  // Each source keeps its own page count, so "load more" moves only the one that unblocks rows.
  const localLimit = Cell.source(CONNECTION_PAGE_SIZE);
  const indexLimit = Cell.source(CONNECTION_PAGE_SIZE);
  const active = Cell.derived(() => route.get().path.startsWith("/connections"));
  const query = Cell.derivedAsync(async (get, signal) => {
    const value = get(search).trim();
    if (value !== "") await delay(SEARCH_DELAY_MS, signal);
    return value;
  });

  const local = createThreadSource(
    localLimit,
    query,
    active,
    async (requested, searched, receivedAt, signal) => {
      const page = await listAllConnectionThreads<ServerThreadPage>(
        LOCAL_DEVICE,
        requested,
        null,
        searched,
        signal,
      );
      return {
        total: page.total,
        threads: page.threads.map(({ workingRemainingMs, ...thread }) => ({
          ...thread,
          device: LOCAL_DEVICE,
          workingUntil: workingRemainingMs === null ? null : receivedAt + workingRemainingMs,
        })),
      };
    },
  );
  const indexed = createThreadSource(
    indexLimit,
    query,
    active,
    async (requested, searched, receivedAt, signal) => {
      const page = await listIndexedThreads(requested, searched, signal);
      return {
        total: page.total,
        threads: page.threads.map((entry) => ({
          ...entry.thread,
          device: entry.device,
          workingUntil:
            entry.workingUntil === null
              ? null
              : receivedAt + Math.max(0, entry.workingUntil - Date.now()),
        })),
      };
    },
  );

  const threads = Cell.derivedAsync(async (get): Promise<ThreadPage> => {
    const here = await get(local);
    // The index is served by this computer too. When it cannot answer, its rows are absent from
    // the list rather than hiding this computer's threads.
    let there = EMPTY_SOURCE;
    try {
      there = await get(indexed);
    } catch {
      // Counted as an exhausted source with nothing in it.
    }
    const merged = mergeRecent<Thread>(
      [
        { items: here.threads, exhausted: here.exhausted },
        { items: there.threads, exhausted: there.exhausted },
      ],
      (thread) => Date.parse(thread.lastActivityAt),
    );
    return {
      threads: merged.visible,
      total: here.total + there.total,
      loadMore: merged.loadMore === 0 ? "local" : merged.loadMore === 1 ? "indexed" : null,
    };
  });

  const loadMore = (source: ThreadSource) => {
    const limit = source === "local" ? localLimit : indexLimit;
    limit.set(Math.min(MAX_CONNECTION_ROWS, limit.get() + CONNECTION_PAGE_SIZE));
  };
  const refresh = () => {
    local.revalidate();
    indexed.revalidate();
  };

  // The visible prefix is revalidated on each activity event. Reset its size
  // when searching rather than retaining a large loaded count.
  search.listen(() => {
    Cell.batch(() => {
      localLimit.set(CONNECTION_PAGE_SIZE);
      indexLimit.set(CONNECTION_PAGE_SIZE);
    });
  });
  const refreshLocal = debounce(() => {
    if (active.peek()) local.revalidate();
  });
  const refreshIndexed = debounce(() => {
    if (active.peek()) indexed.revalidate();
  });
  const refreshIfActive = () => {
    if (active.peek()) refresh();
  };
  onDesktopEvent("activity", refreshLocal);
  onDesktopEvent("remote.threads", refreshIndexed);
  onDesktopEvent("connection.opened", refreshIfActive);
  onDesktopEvent("resync", refreshIfActive);
  onSetup(() => () => {
    refreshLocal.cancel();
    refreshIndexed.cancel();
  });

  return { threads, search, query, loadMore, refresh };
}

export function ActivityProvider(props: ActivityProviderProps) {
  const { children } = props;
  const activityValue = useActivityState();
  return <ActivityScope.Provider value={activityValue}>{children}</ActivityScope.Provider>;
}

export function useActivity() {
  return useScopeContext(ActivityScope);
}
