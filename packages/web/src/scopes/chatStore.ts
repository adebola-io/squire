import { Cell, type SourceCell } from "retend";

import { messageText } from "@/components/views/Chat/chatModel";
import { prepareMarkdown } from "@/components/views/Chat/markdownRender";
import {
  CONVERSATION_PAGE_SIZE,
  DesktopRequestError,
  getConversation,
  getConversationMessages,
  listConversations,
} from "@/platform/desktopClient";
import {
  CONVERSATION_EVENTS,
  type ConversationEvent,
  type ConversationMessage,
  type ConversationSnapshot,
  type DesktopConversation,
  type RemoteConversationsEvent,
} from "@/platform/desktopEvents";
import { LOCAL_DEVICE, refKey, type ConversationRef, type DeviceId } from "@/platform/deviceScope";
import {
  listIndexedConversations,
  listIndexedDevices,
  refreshIndex,
  type IndexedDevice,
} from "@/platform/remoteIndex";
import {
  applyListEvent,
  applyTranscriptEvent,
  conversationRows,
  emptyList,
  mergeConversationUpdates,
  mergeListPage,
  replaceListPage,
  type ConversationList,
  type ConversationRow,
  type ConversationUpdate,
} from "@/scopes/conversationSync";
import { onDesktopEvent, onDevicesEvent } from "@/scopes/DesktopEventsScope";
import { mergeRecent } from "@/utils/mergeRecent";
import { errorMessage } from "@/utils/misc";

const MAX_CACHED_TRANSCRIPTS = 8;
/** Events buffered for one background conversation before its cache is dropped instead. */
const MAX_QUEUED_EVENTS = 200;

/** Prepare message Markdown, enabling interactive rendering for assistant replies. Attachment
 * links in it are served by the conversation's own computer.
 */
function prepareMessages(messages: ConversationMessage[], device: DeviceId) {
  const assistant: string[] = [];
  const reader: string[] = [];
  for (const message of messages) {
    (message.role === "assistant" ? assistant : reader).push(messageText(message));
  }
  return Promise.all([
    prepareMarkdown(assistant, true, device),
    prepareMarkdown(reader, false, device),
  ]);
}

/**
 * Keep earlier pages the user already loaded when a refetch returns only the latest turns.
 * Older messages are stitched on only when the previous snapshot reached into the fresh page,
 * so a gap can never be papered over.
 */
function withOlderHistory(
  fresh: ConversationSnapshot,
  previous: ConversationSnapshot | undefined,
): ConversationSnapshot {
  const floor = fresh.nextBefore;
  if (previous === undefined || floor === null) return fresh;
  const seqOf = (message: ConversationMessage) => message.seq ?? -1;
  const reachesFloor = previous.messages.some((message) => seqOf(message) >= floor);
  let older = previous.messages.filter((message) => {
    const seq = seqOf(message);
    return seq >= 0 && seq < floor;
  });
  if (!reachesFloor || older.length === 0) return fresh;
  // Editability thresholds only move forward. If the oldest fresh request can no longer be
  // edited, nothing before it can be either.
  const oldestRequest = fresh.messages.find((message) => {
    return message.role === "user" && message.status === "complete";
  });
  if (oldestRequest !== undefined && !oldestRequest.editable) {
    older = older.map((message) => (message.editable ? { ...message, editable: false } : message));
  }
  return { ...fresh, messages: [...older, ...fresh.messages], nextBefore: previous.nextBefore };
}

interface BufferedRemoteUpdate {
  device: DeviceId;
  update: ConversationUpdate;
}

interface DisplayedTranscript {
  ref: ConversationRef;
  snapshot: ConversationSnapshot;
}

/** One open conversation's reactive state, shared by whichever pane shows it. */
interface TranscriptSlot {
  snapshot: SourceCell<ConversationSnapshot | null>;
  error: SourceCell<string | null>;
  /** Loads the page before the oldest loaded message; panes never share its pending flag. */
  earlier: ReturnType<typeof Cell.task<null, void>>;
}

interface ChatStoreOptions {
  /** A conversation was deleted on the server or returned 404. */
  onConversationDeleted: (ref: ConversationRef) => void;
}

export type ChatStore = ReturnType<typeof createChatStore>;

/** One event-driven conversation store shared by the sidebar and every open chat pane. Every
 * cache is keyed by `refKey`, so conversations on this computer and on paired ones live side by
 * side—including across split panes.
 */
export function createChatStore(options: ChatStoreOptions) {
  const activeRefs = Cell.source<ConversationRef[]>([]);
  const transcripts = new Map<string, ConversationSnapshot>();
  const slots = new Map<string, TranscriptSlot>();
  const inFlight = new Map<string, Promise<void>>();
  // Conversations already reported deleted: this window's own delete, its event, and a 404 can
  // each find the same one, and the owner should hear about it once.
  const reportedDeleted = new Set<string>();
  const queuedEvents = new Map<string, ConversationEvent[]>();
  // Snapshots invalidated by a gap or resync, kept until the refetch lands so earlier pages the
  // user loaded survive it.
  const retained = new Map<string, ConversationSnapshot>();
  // Conversations whose computer refused the request: the view says so instead of failing.
  const unreachable = new Set<string>();
  const unreachableRevision = Cell.source(0);

  const earlierPages = (ref: ConversationRef) =>
    Cell.task(async (_input: null, signal: AbortSignal) => {
      const key = refKey(ref);
      const current = transcripts.get(key);
      if (current === undefined || current.nextBefore === null) return;
      const page = await getConversationMessages(ref.device, ref.id, current.nextBefore, signal);
      await prepareMessages(page.messages, ref.device);
      const latest = transcripts.get(key);
      // The transcript was refetched or dropped meanwhile. Its window may no longer end where this
      // page begins, so stitching would leave a hole; the user can load the page again.
      if (latest === undefined || latest.nextBefore !== current.nextBefore) return;
      const seen = new Set<string>();
      const messages = [...page.messages, ...latest.messages].filter((message) => {
        if (seen.has(message.id)) return false;
        seen.add(message.id);
        return true;
      });
      remember(key, { ...latest, messages, nextBefore: page.nextBefore });
    });

  /** The slot for a conversation a pane shows, made on first use. Slots of conversations no pane
   * shows go when their transcript is forgotten, so they stay as few as the cache. */
  const slotOf = (ref: ConversationRef): TranscriptSlot => {
    const key = refKey(ref);
    let slot = slots.get(key);
    if (slot === undefined) {
      slot = {
        snapshot: Cell.source<ConversationSnapshot | null>(transcripts.get(key) ?? null),
        error: Cell.source<string | null>(null),
        earlier: earlierPages(ref),
      };
      slots.set(key, slot);
    }
    return slot;
  };

  const isActive = (key: string) => activeRefs.peek().some((ref) => refKey(ref) === key);

  const forget = (key: string) => {
    transcripts.delete(key);
    inFlight.delete(key);
    queuedEvents.delete(key);
    retained.delete(key);
    const slot = slots.get(key);
    if (slot === undefined) return;
    if (isActive(key)) slot.snapshot.set(null);
    else slots.delete(key);
  };

  /** Drop a transcript that must be refetched, keeping its loaded history for the refetch. */
  const invalidate = (key: string) => {
    const previous = transcripts.get(key) ?? retained.get(key);
    transcripts.delete(key);
    inFlight.delete(key);
    queuedEvents.delete(key);
    if (previous !== undefined) retained.set(key, previous);
  };

  const enqueue = (key: string, event: ConversationEvent) => {
    const queue = queuedEvents.get(key) ?? [];
    queue.push(event);
    if (queue.length > MAX_QUEUED_EVENTS && !isActive(key)) {
      // Cheaper to refetch on open than to hold a long run's events in memory.
      forget(key);
      return;
    }
    queuedEvents.set(key, queue);
  };

  const remember = (key: string, snapshot: ConversationSnapshot) => {
    transcripts.delete(key);
    transcripts.set(key, snapshot);
    const slot = slots.get(key);
    if (slot !== undefined) {
      Cell.batch(() => {
        slot.snapshot.set(snapshot);
        slot.error.set(null);
      });
    }
    if (transcripts.size <= MAX_CACHED_TRANSCRIPTS) return;
    for (const other of transcripts.keys()) {
      if (transcripts.size <= MAX_CACHED_TRANSCRIPTS) return;
      if (other === key || isActive(other)) continue;
      forget(other);
    }
  };

  /** Apply buffered events; false means refetch. */
  const flush = (key: string) => {
    const queued = queuedEvents.get(key);
    queuedEvents.delete(key);
    let snapshot = transcripts.get(key);
    if (snapshot === undefined) return true;
    for (const event of queued ?? []) {
      const outcome = applyTranscriptEvent(snapshot, event);
      if (outcome.gap) {
        invalidate(key);
        return false;
      }
      snapshot = outcome.snapshot;
    }
    remember(key, snapshot);
    return true;
  };

  const markUnreachable = (key: string) => {
    if (!unreachable.add(key)) return;
    unreachableRevision.set(unreachableRevision.peek() + 1);
  };
  const clearUnreachable = (key: string) => {
    if (!unreachable.delete(key)) return;
    unreachableRevision.set(unreachableRevision.peek() + 1);
  };

  // This computer's list, as it has always been kept.
  const localList = Cell.source(emptyList());
  const localCursor = Cell.source<string | null | undefined>(undefined);
  // Every paired computer's rows, one list each, from the controller's index.
  const remoteLists = Cell.source<Map<DeviceId, ConversationList>>(new Map());
  const remoteCursor = Cell.source<string | null | undefined>(undefined);
  const devices = Cell.source<IndexedDevice[]>([]);

  /** Whether the index already reports this paired computer off. */
  const knownOffline = (device: DeviceId) =>
    device !== LOCAL_DEVICE && devices.peek().some((entry) => entry.id === device && !entry.online);
  // Conversations the person asked to try again: their next load asks the computer itself, even
  // when the index says it is off.
  const forced = new Set<string>();

  const fetchTranscript = (ref: ConversationRef): Promise<void> => {
    const key = refKey(ref);
    const existing = inFlight.get(key);
    if (existing !== undefined) return existing;
    // Say a computer the index knows is off is offline now, rather than after the proxy spends
    // its wait on it. The `remote.devices` event that reports it back opens the conversation.
    if (knownOffline(ref.device) && !forced.delete(key)) {
      markUnreachable(key);
      return Promise.resolve();
    }

    let request!: Promise<void>;
    request = (async () => {
      let replaced = false;
      try {
        const fresh = await getConversation(ref.device, ref.id);
        await prepareMessages(fresh.messages, ref.device);
        // A retry, reconnect, or replacement may have invalidated this request meanwhile.
        if (inFlight.get(key) !== request) {
          replaced = true;
        } else {
          const current = transcripts.get(key);
          if (current === undefined || fresh.revision > current.revision) {
            remember(key, withOlderHistory(fresh, current ?? retained.get(key)));
          } else {
            slotOf(ref).snapshot.set(current);
          }
          retained.delete(key);
          clearUnreachable(key);
        }
      } catch (error) {
        if (inFlight.get(key) !== request) {
          // An obsolete load must not surface a 404 or other error over its replacement.
          replaced = true;
        } else if (error instanceof DesktopRequestError && error.unreachable) {
          // A paired computer that is off did not fail: the view says it is offline, and the
          // next `remote.devices` event that reports it online loads it.
          markUnreachable(key);
        } else {
          throw error;
        }
      }
      // Loading a conversation is restarted by every socket that opens, and a page opened on a
      // paired computer's conversation opens two of them. Whoever waits on a load that was
      // replaced waits on its replacement, starting one if none has begun, rather than giving
      // up on a conversation that is still being read.
      if (replaced) await fetchTranscript(ref);
    })();
    inFlight.set(key, request);
    const clear = () => {
      if (inFlight.get(key) === request) inFlight.delete(key);
    };
    void request.then(clear, clear);
    return request;
  };

  /** Drop a conversation the server no longer has, and report it (once) so the route and any
   * split holding it can move on. */
  const dropDeleted = (ref: ConversationRef) => {
    const key = refKey(ref);
    forget(key);
    clearUnreachable(key);
    const slot = slots.get(key);
    if (slot !== undefined) {
      Cell.batch(() => {
        slot.snapshot.set(null);
        slot.error.set(null);
      });
    }
    if (reportedDeleted.has(key)) return;
    reportedDeleted.add(key);
    options.onConversationDeleted(ref);
  };

  /** Ensure one active conversation is fetched, flushed, and published to its reactive slot. */
  const syncConversation = async (ref: ConversationRef): Promise<void> => {
    const key = refKey(ref);
    const slot = slotOf(ref);
    slot.error.set(null);
    for (let attempt = 0; attempt < 2; attempt += 1) {
      if (!transcripts.has(key)) {
        try {
          await fetchTranscript(ref);
        } catch (error) {
          if (error instanceof DesktopRequestError && error.status === 404) {
            dropDeleted(ref);
            return;
          }
          slot.error.set(errorMessage(error, "Could not load this conversation"));
          return;
        }
        // Its computer is off; nothing more to wait for.
        if (unreachable.has(key)) return;
      }
      if (!transcripts.has(key)) continue;
      if (flush(key)) {
        const ready = transcripts.get(key);
        if (ready !== undefined) slot.snapshot.set(ready);
        return;
      }
    }
    const ready = transcripts.get(key);
    if (ready !== undefined) slot.snapshot.set(ready);
  };

  /** Apply one computer's event to its conversation, whether cached, open, or queued. */
  const applyConversationEvent = (device: DeviceId, event: ConversationEvent) => {
    const ref: ConversationRef = { device, id: event.conversationId };
    const key = refKey(ref);
    if (event.conversation === null) {
      dropDeleted(ref);
      return;
    }
    const cached = transcripts.get(key);
    if (cached !== undefined) {
      const outcome = applyTranscriptEvent(cached, event);
      if (outcome.gap) {
        invalidate(key);
        if (isActive(key)) void syncConversation(ref);
      } else {
        remember(key, outcome.snapshot);
      }
    } else if (isActive(key)) {
      enqueue(key, event);
      void syncConversation(ref);
    }
  };

  const localLoad = Cell.task(async (reset: boolean, signal: AbortSignal) => {
    const after = reset ? null : localCursor.peek();
    if (after === null && !reset) return;
    const page = await listConversations(LOCAL_DEVICE, signal, "", after);
    if (signal.aborted) return;
    Cell.batch(() => {
      localList.set(reset ? replaceListPage(page) : mergeListPage(localList.peek(), page));
      localCursor.set(page.nextCursor ?? null);
    });
  });

  // How many index rows the lists hold, so a refresh can read back to the same depth.
  let remoteDepth = 0;
  // Index events can arrive while a page is loading. Replay them before publishing the page,
  // otherwise a stale HTTP answer can erase a newly created conversation or read receipt.
  let remoteLoadVersion = 0;
  const duringRemoteLoad = new Map<string, BufferedRemoteUpdate>();
  const bufferRemoteUpdate = (device: DeviceId, update: ConversationUpdate) => {
    if (!remoteLoad.pending.peek()) return;
    duringRemoteLoad.set(refKey({ device, id: update.id }), { device, update });
  };

  /**
   * `false` loads the next page, `true` starts over from the first page, and `"refresh"` starts
   * over but keeps reading until the lists are as deep as they were. A refresh therefore never
   * leaves rows between the first page and the "load more" cursor unread.
   */
  const remoteLoad = Cell.task(async (reset: boolean | "refresh", signal: AbortSignal) => {
    const version = ++remoteLoadVersion;
    duringRemoteLoad.clear();
    const refresh = reset === "refresh";
    const restart = reset !== false;
    let after = restart ? null : (remoteCursor.peek() ?? null);
    if (after === null && !restart) return;
    const wanted = refresh ? remoteDepth : 0;
    const lists = restart ? new Map<DeviceId, ConversationList>() : new Map(remoteLists.peek());
    let loaded = restart ? 0 : remoteDepth;
    let next: string | null | undefined = null;
    do {
      const page = await listIndexedConversations(CONVERSATION_PAGE_SIZE, after, signal);
      if (signal.aborted) return;
      for (const entry of page.conversations) {
        const list = lists.get(entry.device) ?? emptyList();
        lists.set(
          entry.device,
          mergeConversationUpdates(list, [
            {
              id: entry.conversation.id,
              revision: entry.revision,
              conversation: entry.conversation,
            },
          ]),
        );
      }
      loaded += page.conversations.length;
      next = page.nextCursor;
      after = next ?? null;
    } while (refresh && after !== null && loaded < wanted);
    if (signal.aborted || version !== remoteLoadVersion) return;
    for (const { device, update } of duringRemoteLoad.values()) {
      const list = lists.get(device) ?? emptyList();
      lists.set(device, mergeConversationUpdates(list, [update]));
    }
    duringRemoteLoad.clear();
    Cell.batch(() => {
      remoteLists.set(lists);
      remoteCursor.set(next);
    });
    remoteDepth = loaded;
  });

  const devicesLoad = Cell.task(async (_ignored: unknown, signal: AbortSignal) => {
    const page = await listIndexedDevices(signal);
    if (signal.aborted) return;
    devices.set(page.devices);
    // Any active conversation whose computer has come back opens on its own.
    for (const ref of activeRefs.peek()) {
      const listed = page.devices.find((device) => device.id === ref.device);
      if (listed === undefined) continue;
      const key = refKey(ref);
      // A conversation opened before the list arrived is still waiting on the proxy: if its
      // computer is off, say so now.
      if (!listed.online) {
        if (!transcripts.has(key)) markUnreachable(key);
        continue;
      }
      clearUnreachable(key);
      if (transcripts.get(key) === undefined) {
        void syncConversation(ref);
      }
    }
  });

  /** The revision the index holds for a remote conversation, when it is listed. */
  const revisionOf = (ref: ConversationRef): number | null => {
    if (ref.device === LOCAL_DEVICE) return null;
    return remoteLists.peek().get(ref.device)?.entries.get(ref.id)?.revision ?? null;
  };

  const remoteFailed = Cell.derived(() => remoteLoad.error.get() !== null);
  const merged = Cell.derived(() => {
    const localRows = conversationRows(localList.get(), LOCAL_DEVICE);
    const remoteRows: ConversationRow[] = [];
    for (const [device, list] of remoteLists.get()) {
      remoteRows.push(...conversationRows(list, device));
    }
    const localExhausted = localCursor.get() === null;
    // A source that could not be read has nothing more to give: the list shows what it has.
    const remoteExhausted = remoteCursor.get() === null || remoteFailed.get();

    const localPinned = localRows.filter((row) => row.conversation.pinnedAt !== null);
    const localUnpinned = localRows.filter((row) => row.conversation.pinnedAt === null);
    const remotePinned = remoteRows.filter((row) => row.conversation.pinnedAt !== null);
    const remoteUnpinned = remoteRows.filter((row) => row.conversation.pinnedAt === null);

    // Both backends return pinned chats before unpinned ones, so seeing any unpinned row means
    // every pinned row from that source is already loaded.
    const pinned = mergeRecent(
      [
        { items: localPinned, exhausted: localExhausted || localUnpinned.length > 0 },
        { items: remotePinned, exhausted: remoteExhausted || remoteUnpinned.length > 0 },
      ],
      (row) => Date.parse(row.conversation.pinnedAt!),
    );
    if (pinned.loadMore !== null) return pinned;

    const unpinned = mergeRecent(
      [
        { items: localUnpinned, exhausted: localExhausted },
        { items: remoteUnpinned, exhausted: remoteExhausted },
      ],
      (row) => Date.parse(row.conversation.updatedAt),
    );
    return {
      visible: [...pinned.visible, ...unpinned.visible],
      loadMore: unpinned.loadMore,
    };
  });

  const loadMoreConversationSummaries = async () => {
    const more = merged.peek().loadMore;
    if (more === null) return;
    if (more === 0) {
      if (localLoad.pending.get()) return;
      await localLoad.runWith(false);
      return;
    }
    if (remoteLoad.pending.get()) return;
    await remoteLoad.runWith(false);
  };

  /** Both first pages land together, so the list is never half a window. */
  const refreshConversationSummaries = async () => {
    await Promise.all([
      localLoad.runWith(true),
      remoteLoad.runWith(true),
      devicesLoad.runWith(null),
    ]);
  };

  /** Activate 0..3 conversations simultaneously (single chat or split panes). */
  const setActiveRefs = (refs: ConversationRef[]) => {
    activeRefs.set(refs);
    for (const ref of refs) {
      const key = refKey(ref);
      slotOf(ref).earlier.error.set(null);
      // Another computer's transcript is not streamed here: a listed revision newer than the
      // cached one means there is more to read.
      const listed = revisionOf(ref);
      const cached = transcripts.get(key);
      if (listed !== null && cached !== undefined && cached.revision < listed) {
        invalidate(key);
      }
      void syncConversation(ref);
    }
  };

  const show = (ref: ConversationRef | null) => {
    setActiveRefs(ref === null ? [] : [ref]);
  };

  const updateRemoteList = (
    device: DeviceId,
    mutate: (list: ConversationList | undefined) => ConversationList | undefined,
  ) => {
    const lists = new Map(remoteLists.peek());
    const current = lists.get(device);
    const updated = mutate(current);
    if (updated === undefined || updated === current) return undefined;
    lists.set(device, updated);
    remoteLists.set(lists);
    return updated;
  };

  /** A read acknowledgement comes from the owning computer, so it takes effect locally
   * before the controller's index or event stream catches up. Do not clear a newer reply. */
  const conversationSeen = (ref: ConversationRef, acknowledged: DesktopConversation) => {
    const update = (list: ConversationList) => {
      const row = list.entries.get(ref.id);
      if (row === undefined || row.conversation === null) return list;
      const current = row.conversation;
      if (row.revision > acknowledged.rev || current.lastSeq > acknowledged.lastSeq) return list;
      return mergeConversationUpdates(list, [
        {
          id: ref.id,
          revision: acknowledged.rev,
          conversation: {
            ...current,
            lastSeenSeq: Math.max(current.lastSeenSeq, acknowledged.lastSeenSeq),
            unread: acknowledged.unread,
          },
        },
      ]);
    };

    if (ref.device === LOCAL_DEVICE) {
      localList.set(update(localList.peek()));
    } else {
      const updated = updateRemoteList(ref.device, (list) => (list ? update(list) : undefined));
      const entry = updated?.entries.get(ref.id);
      if (entry !== undefined) {
        bufferRemoteUpdate(ref.device, {
          id: ref.id,
          revision: entry.revision,
          conversation: entry.conversation,
        });
      }
    }
    const key = refKey(ref);
    const cached = transcripts.get(key);
    if (cached !== undefined && cached.conversation.lastSeq <= acknowledged.lastSeq) {
      remember(key, {
        ...cached,
        conversation: {
          ...cached.conversation,
          lastSeenSeq: Math.max(cached.conversation.lastSeenSeq, acknowledged.lastSeenSeq),
          unread: acknowledged.unread,
        },
      });
    }
  };

  /** Apply a conversation mutation (such as pinning) immediately on both local and remote rows,
   * and ask a paired computer's index to catch up. */
  const conversationUpdated = (ref: ConversationRef, updated: DesktopConversation) => {
    const update: ConversationUpdate = {
      id: ref.id,
      revision: updated.rev,
      conversation: updated,
    };
    if (ref.device === LOCAL_DEVICE) {
      localList.set(mergeConversationUpdates(localList.peek(), [update]));
    } else {
      updateRemoteList(ref.device, (list) =>
        mergeConversationUpdates(list ?? emptyList(), [update]),
      );
      bufferRemoteUpdate(ref.device, update);
      void refreshIndex(ref.device).catch(() => {});
    }
    const key = refKey(ref);
    const cached = transcripts.get(key);
    if (cached !== undefined && cached.conversation.rev <= updated.rev) {
      remember(key, {
        ...cached,
        conversation: { ...cached.conversation, pinnedAt: updated.pinnedAt },
      });
    }
  };

  /** A conversation this window deleted. It goes now rather than when an event reports it, so a
   * split holding it closes the pane at once; the event that follows finds it already reported.
   * Another computer's index is also asked to catch up, so a page read before the delete cannot
   * bring the row back for long.
   */
  const conversationDeleted = (ref: ConversationRef) => {
    if (ref.device === LOCAL_DEVICE) {
      const list = localList.peek();
      const entry = list.entries.get(ref.id);
      if (entry !== undefined && entry.conversation !== null) {
        localList.set(
          mergeConversationUpdates(list, [
            { id: ref.id, revision: entry.revision, conversation: null },
          ]),
        );
      }
      dropDeleted(ref);
      return;
    }
    let update: ConversationUpdate | null = null;
    updateRemoteList(ref.device, (list) => {
      const entry = list?.entries.get(ref.id);
      if (list === undefined || entry === undefined || entry.conversation === null) {
        return undefined;
      }
      update = { id: ref.id, revision: entry.revision, conversation: null };
      return mergeConversationUpdates(list, [update]);
    });
    if (update !== null) bufferRemoteUpdate(ref.device, update);
    dropDeleted(ref);
    void refreshIndex(ref.device).catch(() => {});
  };

  /** Ask an unreachable conversation's computer again, keeping the offline view up meanwhile:
   * success replaces it with the conversation, failure leaves it. The index is asked to read the
   * computer again too, so its state catches up either way. */
  const retryUnreachable = async (ref: ConversationRef) => {
    forced.add(refKey(ref));
    void refreshIndex(ref.device).catch(() => {});
    await syncConversation(ref);
  };

  const retryConversation = (ref: ConversationRef) => {
    const key = refKey(ref);
    forget(key);
    clearUnreachable(key);
    void syncConversation(ref);
  };

  const loadEarlierMessages = async (ref: ConversationRef) => {
    const { earlier } = slotOf(ref);
    if (earlier.pending.get()) return;
    await earlier.runWith(null);
  };

  /** One computer's event for one conversation. An open conversation's applies at once, which is
   * what redraws its pane; a cached or loading one queues it for when it is opened; any other
   * loads fresh then, so its event is not kept. A deletion is dropped wherever it lands, so a
   * split holding that conversation is pruned even when the split is not open.
   */
  const routeConversationEvent = (device: DeviceId, event: ConversationEvent) => {
    const ref: ConversationRef = { device, id: event.conversationId };
    const key = refKey(ref);
    if (isActive(key)) {
      applyConversationEvent(device, event);
    } else if (event.conversation === null) {
      dropDeleted(ref);
    } else if (transcripts.has(key) || inFlight.has(key)) {
      enqueue(key, event);
    }
  };

  const handleLocalConversationEvent = (event: ConversationEvent) => {
    const list = localList.peek();
    const nextList = applyListEvent(list, event);
    if (nextList === "refetch") {
      void refreshConversationSummaries();
    } else if (nextList !== list) {
      localList.set(nextList);
    }
    routeConversationEvent(LOCAL_DEVICE, event);
  };

  const handleRemoteListEvent = (event: RemoteConversationsEvent) => {
    if (event.reset) {
      // The old rows stay on screen until the reload replaces them.
      void remoteLoad.runWith("refresh");
      return;
    }
    for (const update of event.entries) bufferRemoteUpdate(event.device, update);
    updateRemoteList(event.device, (list) =>
      mergeConversationUpdates(list ?? emptyList(), event.entries),
    );
  };

  const reload = () => {
    const active = activeRefs.peek();
    const kept = new Map<string, ConversationSnapshot>();
    for (const ref of active) {
      const key = refKey(ref);
      const prev = transcripts.get(key);
      if (prev !== undefined) kept.set(key, prev);
    }
    transcripts.clear();
    inFlight.clear();
    queuedEvents.clear();
    retained.clear();
    for (const [key, prev] of kept) retained.set(key, prev);
    void refreshConversationSummaries();
    for (const ref of active) void syncConversation(ref);
  };

  const activeRemoteDevices = Cell.derived((): DeviceId[] => {
    const seen = new Set<DeviceId>();
    for (const ref of activeRefs.get()) {
      if (ref.device !== LOCAL_DEVICE) seen.add(ref.device);
    }
    return [...seen];
  });

  for (const type of CONVERSATION_EVENTS) {
    onDesktopEvent(type, handleLocalConversationEvent);
    // A paired computer's events arrive on its own socket, and only while one of its
    // conversations is open here.
    onDevicesEvent(activeRemoteDevices, type, (device, event) => {
      routeConversationEvent(device, event);
    });
  }
  // A paired computer's socket opens a few seconds after its conversation is shown, and what it
  // said before then was never heard: read its open conversations again once it is listening.
  onDevicesEvent(activeRemoteDevices, "connection.opened", (device) => {
    for (const ref of activeRefs.peek()) {
      if (ref.device !== device) continue;
      invalidate(refKey(ref));
      void syncConversation(ref);
    }
  });
  onDesktopEvent("remote.conversations", handleRemoteListEvent);
  onDesktopEvent("remote.devices", () => void devicesLoad.runWith(null));
  onDesktopEvent("resync", reload);
  onDesktopEvent("connection.opened", reload);

  const summaryFor = (refCell: Cell<ConversationRef | null>) =>
    Cell.derived((): ConversationRow | null => {
      const ref = refCell.get();
      if (ref === null) return null;
      const list =
        ref.device === LOCAL_DEVICE ? localList.get() : remoteLists.get().get(ref.device);
      const conversation = list?.entries.get(ref.id)?.conversation ?? null;
      return conversation === null ? null : { device: ref.device, key: refKey(ref), conversation };
    });

  /** Per-pane reactive slice derived from `refCell`. While the pane switches to a conversation
   * that has not loaded yet, it keeps showing the previous one (`switching` is true), and clears
   * it when the next one fails or is offline so the pane never shows a stale transcript as
   * current. */
  const viewFor = (refCell: Cell<ConversationRef | null>) => {
    let lastShown: DisplayedTranscript | null = null;
    const displayed = Cell.derived((): DisplayedTranscript | null => {
      const ref = refCell.get();
      if (ref === null) {
        lastShown = null;
        return null;
      }
      const key = refKey(ref);
      const slot = slotOf(ref);
      const snap = slot.snapshot.get();
      const err = slot.error.get();
      unreachableRevision.get();
      const off = unreachable.has(key);
      if (snap !== null) {
        lastShown = { ref, snapshot: snap };
        return lastShown;
      }
      if (err !== null || off) {
        lastShown = null;
        return null;
      }
      return lastShown;
    });
    const snapshot = Cell.derived(() => displayed.get()?.snapshot ?? null);
    const shown = Cell.derived(() => displayed.get()?.ref ?? null);
    const switching = Cell.derived(() => {
      const ref = refCell.get();
      const current = shown.get();
      if (ref === null || current === null) return false;
      return refKey(current) !== refKey(ref);
    });
    const transcriptError = Cell.derived(() => {
      const ref = refCell.get();
      return ref === null ? null : slotOf(ref).error.get();
    });
    const earlierMessagesError = Cell.derived(() => {
      const ref = refCell.get();
      const error = ref === null ? null : slotOf(ref).earlier.error.get();
      return error === null ? null : errorMessage(error, "Could not load earlier messages");
    });
    const loadingEarlierMessages = Cell.derived(() => {
      const ref = refCell.get();
      return ref === null ? false : slotOf(ref).earlier.pending.get();
    });
    const transcriptUnreachable = Cell.derived(() => {
      unreachableRevision.get();
      const ref = refCell.get();
      return ref !== null && unreachable.has(refKey(ref));
    });
    const summary = summaryFor(refCell);
    return {
      snapshot,
      shown,
      switching,
      transcriptError,
      earlierMessagesError,
      loadingEarlierMessages,
      transcriptUnreachable,
      summary,
    };
  };

  const conversationSummaries = Cell.derived(() => merged.get().visible);
  const offlineDevices = Cell.derived(
    () =>
      new Set(
        devices
          .get()
          .filter((d) => !d.online)
          .map((d) => d.id),
      ),
  );
  const summariesError = Cell.derived(
    () => localLoad.error.get()?.message ?? remoteLoad.error.get()?.message ?? null,
  );
  const hasMoreConversationSummaries = Cell.derived(() => merged.get().loadMore !== null);
  const loadingMoreConversationSummaries = Cell.derived(
    () => (localLoad.pending.get() || remoteLoad.pending.get()) && merged.peek().visible.length > 0,
  );

  return {
    show,
    setActiveRefs,
    viewFor,
    summaryFor,
    loadEarlierMessages,
    conversationSeen,
    conversationUpdated,
    conversationDeleted,
    retryUnreachable,
    indexedDevices: devices,
    retryConversation,
    loadMoreConversationSummaries,
    refreshConversationSummaries,
    conversationSummaries,
    offlineDevices,
    summariesError,
    hasMoreConversationSummaries,
    loadingMoreConversationSummaries,
  };
}
