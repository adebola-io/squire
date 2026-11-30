import { localGet, localPost } from "./desktopClient";
import type {
  DesktopConversation,
  IndexedThreadSummary,
  RoutineRecord,
  RoutineTab,
} from "./desktopEvents";
import type { DeviceId } from "./deviceScope";

/**
 * The controller's index of its paired computers: their conversation, Connection, and routine
 * summaries, kept in this computer's own database. These routes are local only, so they are read
 * directly rather than through a computer's proxy, and one request answers for every computer at
 * once.
 */
const INDEX = "/desktop/remote/index";

/** One computer the index holds, and how its index is kept current. */
export interface IndexedDevice {
  id: DeviceId;
  name: string;
  kind: string | null;
  /** Whether the computer answered the last time it was reached. */
  online: boolean;
  /** `changes` follows that computer's change feed; `list` reads its newest page instead. Null
   * until the computer has been reached once. */
  mode: "changes" | "list" | null;
  /** Unix milliseconds of the last successful sync, or null. */
  syncedAt: number | null;
  /** Why it could not be reached, or null. */
  error: string | null;
}

export interface IndexedDevices {
  devices: IndexedDevice[];
}

/** One conversation of another computer, as that computer describes it. */
export interface IndexedConversation {
  device: DeviceId;
  /** That computer's revision of the conversation. */
  revision: number;
  conversation: DesktopConversation;
}

export interface IndexedConversationPage {
  conversations: IndexedConversation[];
  /** The next page's `after`, or null at the end. */
  nextCursor: string | null;
}

/** One Connection thread as its own computer describes it. */
export interface IndexedThread {
  device: DeviceId;
  /** That computer's revision of the thread. */
  revision: number;
  thread: IndexedThreadSummary;
  /** Unix milliseconds until which that computer reports work running, or null. */
  workingUntil: number | null;
}

export interface IndexedThreadPage {
  threads: IndexedThread[];
  /** How many threads match, across every computer. */
  total: number;
}

/** One routine of another computer, as that computer describes it. */
export interface IndexedRoutine {
  device: DeviceId;
  /** That computer's revision of the routine. */
  revision: number;
  routine: RoutineRecord;
}

export interface IndexedRoutinePage {
  routines: IndexedRoutine[];
  total: number;
  nextOffset: number | null;
}

/** Every computer this one indexes, and whether each can be reached. */
export const listIndexedDevices = (signal?: AbortSignal) =>
  localGet<IndexedDevices>(`${INDEX}/devices`, signal);

/** One page of every computer's conversations, newest first. */
export const listIndexedConversations = (
  limit: number,
  after: string | null,
  signal?: AbortSignal,
) => {
  const params = new URLSearchParams({ limit: String(limit) });
  if (after !== null) params.set("after", after);
  return localGet<IndexedConversationPage>(`${INDEX}/conversations?${params}`, signal);
};

/** Every computer searched at once. A computer that answers keeps its own highlights; one that
 * cannot is searched in the index instead, so the answer is always one page. */
export const searchIndexedConversations = (query: string, signal?: AbortSignal) => {
  const params = new URLSearchParams({ q: query });
  return localGet<IndexedConversationPage>(`${INDEX}/conversations?${params}`, signal);
};

/** Every computer's Connection threads, most recent activity first. An empty query lists them. */
export const listIndexedThreads = (limit: number, query = "", signal?: AbortSignal) => {
  const params = new URLSearchParams({ limit: String(limit), q: query });
  return localGet<IndexedThreadPage>(`${INDEX}/threads?${params}`, signal);
};

/** Every computer's routines for one tab, newest updated first. */
export const listIndexedRoutines = (
  tab: RoutineTab,
  query = "",
  limit = 50,
  offset = 0,
  signal?: AbortSignal,
) => {
  const params = new URLSearchParams({
    tab,
    limit: String(limit),
    offset: String(offset),
  });
  if (query) params.set("q", query);
  return localGet<IndexedRoutinePage>(`${INDEX}/routines?${params}`, signal);
};

/** Asks for one computer's index to be brought up to date now, or every computer's. */
export const refreshIndex = async (device?: DeviceId): Promise<void> => {
  await localPost<unknown>(`${INDEX}/refresh`, device === undefined ? {} : { device });
};
