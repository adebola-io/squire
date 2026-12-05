import { Cell, createScope, onSetup, useScopeContext, type SourceCell } from "retend";
import { useDocumentVisibility } from "retend-utils/hooks";
import type { JSX } from "retend/jsx-runtime";
import { useCurrentRoute, useRouteQuery, useRouter } from "retend/router";

import { useChatDrag, type SnapTarget } from "@/components/views/Chat/chatDrag";
import {
  branchConversation,
  cancelConversationAuthWait,
  cancelConversationJob,
  deleteConversation,
  deleteQueuedMessage,
  DesktopRequestError,
  editConversationMessage,
  editQueuedMessage,
  getAgentProviders,
  markConversationSeen,
  sendConversationMessage,
  sendQueuedNow,
  startConversation,
  stopConversation,
  type AttachmentInput,
} from "@/platform/desktopClient";
import {
  type ActiveAuthPrompt,
  type ConversationMessage,
  type ConversationSnapshot,
  type DesktopMessage,
  type DesktopMessageOf,
  type ModelRef,
} from "@/platform/desktopEvents";
import { LOCAL_DEVICE, refKey, type ConversationRef, type DeviceId } from "@/platform/deviceScope";
import { useChatCompletionSound } from "@/scopes/chatCompletionSound";
import { createChatStore, type ChatStore } from "@/scopes/chatStore";
import { onDesktopEvent, onDevicesEvent, onEventFrom } from "@/scopes/DesktopEventsScope";
import { useDevices } from "@/scopes/DevicesScope";
import { createModelDiscoveryStore, type ModelDiscoveryStore } from "@/scopes/modelDiscovery";
import { createSplitChatStore, type SplitGroup } from "@/scopes/splitChatStore";
import { useVisibleClock } from "@/utils/hooks";
import { errorMessage } from "@/utils/misc";

interface ChatProviderProps {
  children: JSX.Children;
}

interface WithConversationId {
  conversationId: string;
}

interface ConversationError {
  /** `refKey` of the conversation the error belongs to. */
  key: string;
  message: string;
}

/** The client key of a message the server accepted, and the conversation it went to. */
interface AcceptedMessage {
  key: string;
  messageKey: string;
}

interface SeenMarker {
  revision: number;
  through: number;
}

export interface PendingConversationDelete {
  ref: ConversationRef;
  title: string;
  onDeleted?: () => void;
}

/** A staged file as the optimistic bubble shows it, before the server stores it. */
export interface AttachmentPreview {
  name: string;
  mimeType: string;
  bytes: number;
  /** Local `blob:` URL for an image, or `""`. */
  previewUrl: string;
  width?: number;
  height?: number;
}

export interface OutgoingMessage {
  text: string;
  attachments: AttachmentInput[];
  clientMessageId: string;
  /** What the bubble shows for `attachments`, in the same order. */
  previews: AttachmentPreview[];
}

export interface SendOutcome {
  sent: boolean;
  /** Resolves once the optimistic bubble, and with it any use of the previews, is gone. */
  settled: Promise<void>;
}

interface OptimisticEntry {
  /** `refKey` of the conversation the user sent in, or `null` for New Chat. */
  targetKey: string | null;
  /** Once `startConversation` returns an ID, bridges `null -> resolvedKey` until the snapshot loads. */
  resolvedKey: string | null;
  clientMessageId: string;
  text: string;
  previews: AttachmentPreview[];
  createdAt: string;
  settle: () => void;
}

const OPTIMISTIC_ID_PREFIX = "optimistic:";

/** True for a user message the server has not confirmed yet. */
export function isOptimisticMessage(message: ConversationMessage): boolean {
  return message.id.startsWith(OPTIMISTIC_ID_PREFIX);
}

function snapshotHasClientMessage(
  snapshot: ConversationSnapshot | null,
  clientMessageId: string,
): boolean {
  if (snapshot === null) return false;
  return (
    snapshot.messages.some((message) => message.clientMessageId === clientMessageId) ||
    snapshot.queued.some((message) => message.clientMessageId === clientMessageId)
  );
}

function matchesOptimisticTarget(entry: OptimisticEntry, key: string | null): boolean {
  return key === entry.targetKey || (entry.resolvedKey !== null && key === entry.resolvedKey);
}

function buildOptimisticMessage(entry: OptimisticEntry, seq: number): ConversationMessage {
  return {
    id: `${OPTIMISTIC_ID_PREFIX}${entry.clientMessageId}`,
    clientMessageId: entry.clientMessageId,
    epochId: null,
    seq,
    role: "user",
    routineWake: false,
    routineWakeInfo: null,
    finishedJobs: [],
    createdAt: entry.createdAt,
    responseStartedAt: null,
    model: null,
    parts: entry.text === "" ? [] : [{ type: "text", text: entry.text }],
    usage: null,
    status: "complete",
    // No server hash exists yet; `attachmentPreviewUrl` supplies the local preview.
    attachments: entry.previews.map((preview, index) => ({
      index,
      hash: "",
      name: preview.name,
      mimeType: preview.mimeType,
      bytes: preview.bytes,
      width: preview.width ?? null,
      height: preview.height ?? null,
    })),
    editable: false,
    hasReasoning: false,
    joinedRun: false,
  };
}

function buildOptimisticSnapshot(entry: OptimisticEntry): ConversationSnapshot {
  return {
    conversation: {
      rev: 0,
      activeEpochStartSeq: 1,
      lastSeq: 1,
      id: `${OPTIMISTIC_ID_PREFIX}${entry.clientMessageId}`,
      kind: "chat",
      title: "New Chat",
      titleSource: "none",
      createdAt: entry.createdAt,
      updatedAt: entry.createdAt,
      pinnedAt: null,
      currentModel: null,
      executionStatus: "idle",
      executionStartedAt: null,
      executionError: null,
      preview: entry.text || null,
      titleHighlight: null,
      matchExcerpt: null,
      lastSeenSeq: 1,
      unread: false,
      branchedFromConversation: null,
      branchedFromMessage: null,
      routineId: null,
      routineName: null,
      routineMode: null,
      routineDeleted: false,
    },
    messages: [buildOptimisticMessage(entry, 1)],
    queued: [],
    jobs: [],
    live: null,
    authWaits: [],
    nextBefore: null,
    revision: 0,
  };
}

function applyOptimisticOverlay(
  base: ConversationSnapshot | null,
  entry: OptimisticEntry | null,
  key: string | null,
): ConversationSnapshot | null {
  if (entry === null || !matchesOptimisticTarget(entry, key)) return base;
  if (snapshotHasClientMessage(base, entry.clientMessageId)) return base;
  if (base === null) return buildOptimisticSnapshot(entry);
  return {
    ...base,
    messages: [...base.messages, buildOptimisticMessage(entry, base.conversation.lastSeq + 1)],
  };
}

type ChatOperation = () => Promise<void>;

/** Route for an existing conversation, or for the new-chat screen. */
export function chatPath(ref: ConversationRef | null) {
  if (ref === null) return "/chat";
  const id = encodeURIComponent(ref.id);
  return ref.device === LOCAL_DEVICE ? `/chat/${id}` : `/devices/${ref.device}/chat/${id}`;
}

/** Route for a persistent horizontal split group. */
export function splitPath(splitId: string) {
  return `/split/${encodeURIComponent(splitId)}`;
}

/** One discovery store per computer, so a model list is never shown on the wrong one. */
function createDiscoveryCache(initialDevice: DeviceId) {
  const stores = new Map<DeviceId, ModelDiscoveryStore>();
  let active = initialDevice;
  const forDevice = (device: DeviceId) => {
    let store = stores.get(device);
    if (store === undefined) {
      store = createModelDiscoveryStore(device);
      stores.set(device, store);
    }
    return store;
  };
  return {
    /** Follow the computer the composer is showing. */
    use: (device: DeviceId) => {
      active = device;
    },
    models: (profileId: string) => forDevice(active).models(profileId),
    refresh: (profileId: string) => forDevice(active).refresh(profileId),
    invalidate: () => {
      for (const store of stores.values()) store.invalidate();
    },
    dispose: () => {
      for (const store of stores.values()) store.dispose();
      stores.clear();
    },
  };
}

export interface ScrollMessageRequest {
  id: string;
  seq: number;
}

export interface PaneDragHandlers {
  onDragEnter: (event: DragEvent) => void;
  onDragOver: (event: DragEvent) => void;
  onDragLeave: (event: DragEvent) => void;
  onDrop: (event: DragEvent) => void;
}

interface PaneControllerOptions {
  store: ChatStore;
  selected: Cell<ConversationRef | null>;
  runOnChoice: Cell<DeviceId>;
  paneMode: Cell<"single" | "split">;
  paneFocused: Cell<boolean>;
  reasoningText: Map<string, string>;
  reasoningEndedBy: Map<string, string>;
  reasoningRevision: SourceCell<number>;
  accepted: SourceCell<AcceptedMessage | null>;
  acknowledgedSeen: Map<string, SeenMarker>;
  open: (ref: ConversationRef | null) => Promise<void>;
  selectedStep: Cell<string | null>;
  setSelectedStep: (stepId: string | null) => void;
}

/** Build the per-pane reactive chat slice used by both single mode and split panes. */
function usePaneController(options: PaneControllerOptions) {
  const {
    store,
    selected,
    runOnChoice,
    paneMode,
    paneFocused,
    reasoningText,
    reasoningEndedBy,
    reasoningRevision,
    accepted,
    acknowledgedSeen,
    open,
    selectedStep,
    setSelectedStep,
  } = options;

  const operation = Cell.task(async (action: ChatOperation) => {
    await action();
    return true;
  });
  let scrollSeq = 0;
  const scrollMessageRequest = Cell.source<ScrollMessageRequest | null>(null);
  const scrollToMessage = (id: string) => {
    scrollSeq += 1;
    scrollMessageRequest.set({ id, seq: scrollSeq });
  };
  let paneDragHandlers: PaneDragHandlers | null = null;
  /** Route this pane's file drops to `handlers`. The returned function unregisters them, and only
   * them, so a composer that replaces another keeps its handlers when the old one tears down. */
  const registerPaneDragHandlers = (handlers: PaneDragHandlers) => {
    paneDragHandlers = handlers;
    return () => {
      if (paneDragHandlers === handlers) paneDragHandlers = null;
    };
  };
  const paneDragEvents: PaneDragHandlers = {
    onDragEnter: (event) => {
      if (paneMode.peek() === "split") paneDragHandlers?.onDragEnter(event);
    },
    onDragOver: (event) => {
      if (paneMode.peek() === "split") paneDragHandlers?.onDragOver(event);
    },
    onDragLeave: (event) => {
      if (paneMode.peek() === "split") paneDragHandlers?.onDragLeave(event);
    },
    onDrop: (event) => {
      if (paneMode.peek() === "split") paneDragHandlers?.onDrop(event);
    },
  };
  const selectedKey = Cell.derived(() => {
    const ref = selected.get();
    return ref === null ? null : refKey(ref);
  });
  const selectedDevice = Cell.derived(() => selected.get()?.device ?? null);
  const activeDevice = Cell.derived(() => selected.get()?.device ?? runOnChoice.get());

  const view = store.viewFor(selected);
  const {
    snapshot: serverSnapshot,
    shown,
    switching: rawSwitching,
    transcriptError,
    earlierMessagesError,
    loadingEarlierMessages,
    transcriptUnreachable,
    summary,
  } = view;

  // Optimistic user message layered purely on top of `serverSnapshot` (never mutating `chatStore`).
  // Drops out once `serverSnapshot` contains the matching `clientMessageId`, when the pane moves
  // to another conversation, or when the send fails.
  const optimistic = Cell.source<OptimisticEntry | null>(null);
  const clearOptimistic = () => {
    const previous = optimistic.peek();
    if (previous === null) return;
    optimistic.set(null);
    previous.settle();
  };
  onSetup(() => () => clearOptimistic());

  const snapshot = Cell.derived(() =>
    applyOptimisticOverlay(serverSnapshot.get(), optimistic.get(), selectedKey.get()),
  );
  // Avoid dimming the freshly sent optimistic message while a brand-new conversation's initial
  // snapshot is still being fetched right after `startConversation`.
  const switching = Cell.derived(() => {
    if (!rawSwitching.get()) return false;
    const entry = optimistic.get();
    return !(
      entry !== null &&
      serverSnapshot.get() === null &&
      matchesOptimisticTarget(entry, selectedKey.get())
    );
  });

  serverSnapshot.listen((current) => {
    const entry = optimistic.peek();
    if (entry !== null && snapshotHasClientMessage(current, entry.clientMessageId)) {
      clearOptimistic();
    }
  });

  const stopError = Cell.source<ConversationError | null>(null);
  const operationOwner = Cell.source<string | null>(null);
  const error = Cell.derived(() => {
    const key = selectedKey.get();
    const operationMessage = operationOwner.get() === key ? operation.error.get()?.message : null;
    const stopped = stopError.get();
    return operationMessage ?? (stopped?.key === key ? stopped.message : null);
  });

  // Show reasoning only for the open conversation, and only while its run is active. Holding it
  // until the run ends keeps the work log's live step mounted between a finished model turn and
  // its stored message; switching chats and finishing need no reset of their own.
  const liveReasoning = Cell.derived(() => {
    reasoningRevision.get();
    const key = selectedKey.get();
    const current = snapshot.get();
    if (key === null || current === null) return "";
    if (current.conversation.executionStatus !== "running") return "";
    // Ending in the same derivation as the reply landing keeps both in one update.
    const endedBy = reasoningEndedBy.get(key);
    if (endedBy !== undefined && current.messages.some((message) => message.id === endedBy)) {
      return "";
    }
    return reasoningText.get(key) ?? "";
  });

  const authWaits = Cell.derived((): ActiveAuthPrompt[] => snapshot.get()?.authWaits ?? []);
  const live = Cell.derived(() => snapshot.get()?.live ?? null);

  const modelIntent = Cell.source<ModelRef | null>(null);
  const nativeOptions = Cell.source<unknown>(null);
  const providerRevision = Cell.source(0);
  const discovery = createDiscoveryCache(activeDevice.peek());
  onEventFrom(activeDevice, "acp.changed", () => {
    discovery.invalidate();
    providerRevision.set(providerRevision.peek() + 1);
  });
  onSetup(() => () => discovery.dispose());

  const providers = Cell.derivedAsync(async (get, signal) => {
    get(providerRevision);
    const device = get(activeDevice);
    // A computer the index reports off fails at once, as the proxy would after its wait.
    if (get(store.offlineDevices).has(device)) {
      throw new DesktopRequestError("That device is offline.", 502, undefined, true);
    }
    return await getAgentProviders(device, signal);
  });

  const selectedModel = Cell.derivedAsync(async (get) => {
    const chosen = get(modelIntent) ?? get(serverSnapshot)?.conversation.currentModel;
    if (chosen) return chosen;
    // A failed read is null, as when the computer is offline: no model is chosen yet, and the
    // chat view says why.
    return (await get(providers))?.defaultModel ?? null;
  });

  const selectModel = (model: ModelRef) => {
    Cell.batch(() => {
      modelIntent.set(model);
      nativeOptions.set(null);
    });
  };

  activeDevice.listen((device) => {
    discovery.use(device);
    // Model IDs and request options belong to the previous computer, not the next one.
    Cell.batch(() => {
      modelIntent.set(null);
      nativeOptions.set(null);
    });
  });

  selectedKey.listen((nextKey) => {
    const entry = optimistic.peek();
    Cell.batch(() => {
      if (entry !== null && !matchesOptimisticTarget(entry, nextKey)) clearOptimistic();
      modelIntent.set(null);
      nativeOptions.set(null);
      // Clear errors associated with the previous conversation.
      operation.error.set(null);
      stopError.set(null);
    });
  });

  let attemptedSeenKey: string | null = null;
  const seen = Cell.task(async (ref: ConversationRef, signal: AbortSignal) => {
    const current = serverSnapshot.get();
    if (current === null || current.conversation.id !== ref.id) return;
    const through = current.conversation.lastSeq;
    const updated = await markConversationSeen(ref.device, ref.id, through);
    if (signal.aborted) return;
    const key = refKey(ref);
    acknowledgedSeen.set(key, { revision: updated.rev, through });
    store.conversationSeen(ref, updated);
  });
  const documentVisibility = useDocumentVisibility();
  const markSeen = () => {
    const current = serverSnapshot.get();
    const ref = selected.peek();
    const displayed = shown.peek();
    if (
      current === null ||
      ref === null ||
      displayed === null ||
      refKey(displayed) !== refKey(ref) ||
      current.conversation.id !== ref.id ||
      !current.conversation.unread ||
      documentVisibility.peek() !== "visible" ||
      seen.pending.get()
    ) {
      return;
    }
    const key = refKey(ref);
    const acknowledged = acknowledgedSeen.get(key);
    if (
      current.conversation.lastSeq <= current.conversation.lastSeenSeq ||
      (acknowledged !== undefined &&
        current.conversation.rev <= acknowledged.revision &&
        current.conversation.lastSeq <= acknowledged.through)
    ) {
      return;
    }
    attemptedSeenKey = key;
    void seen.runWith(ref);
  };
  serverSnapshot.listen(markSeen);
  shown.listen(markSeen);
  documentVisibility.listen(markSeen);
  paneFocused.listen((focused) => {
    if (focused) markSeen();
  });
  // If another chat opened during a read request, it must get its own acknowledgement when
  // that request finishes. Also handle any newer messages that arrived during the request.
  seen.pending.listen((pending) => {
    if (!pending && (seen.error.peek() === null || selectedKey.peek() !== attemptedSeenKey)) {
      markSeen();
    }
  });
  onSetup(() => {
    markSeen();
  });

  const conversationError = Cell.derived(() => transcriptError.get() ?? earlierMessagesError.get());
  const acceptedMessageKey = Cell.derived(() => {
    const note = accepted.get();
    return note !== null && note.key === selectedKey.get() ? note.messageKey : null;
  });

  // True while the send request is in flight.
  const sending = Cell.source(false);
  let stoppedWhileSending = false;

  const run = async (action: ChatOperation) => {
    if (operation.pending.get()) {
      return false;
    }
    operationOwner.set(selectedKey.get());
    const succeeded = await operation.runWith(action);
    return succeeded === true && operation.error.get() === null;
  };

  const withSelected = (action: (ref: ConversationRef) => Promise<unknown>) =>
    run(async () => {
      const ref = selected.get();
      if (ref !== null) await action(ref);
    });

  const sendMessage = (text: string, attachments: AttachmentInput[], clientMessageId: string) =>
    run(async () => {
      const current = selected.get();
      const opts = nativeOptions.get();
      const model = await selectedModel.get();
      if (current === null) {
        // Create and send in one request so a failed first message cannot leave an empty chat.
        const device = activeDevice.get();
        const conversation = await startConversation(device, {
          text,
          modelRef: model,
          nativeOptions: opts,
          attachments,
          clientMessageId,
        });
        if (selected.peek() === null) {
          const nextRef = { device, id: conversation.id };
          const entry = optimistic.peek();
          if (entry !== null) optimistic.set({ ...entry, resolvedKey: refKey(nextRef) });
          await open(nextRef);
        }
      } else {
        await sendConversationMessage(
          current.device,
          current.id,
          text,
          model,
          opts,
          attachments,
          clientMessageId,
        );
      }
      // Refresh the default-model summary after sending without invalidating provider
      // configuration.
      providerRevision.set(providerRevision.get() + 1);
    });

  // Server events remain the source of truth; only the outgoing user message is overlaid
  // optimistically until the matching `clientMessageId` is confirmed.
  return {
    selected,
    selectedKey,
    selectedDevice,
    activeDevice,
    paneMode,
    paneFocused,
    selectedStep,
    setSelectedStep,
    scrollMessageRequest: scrollMessageRequest as Cell<ScrollMessageRequest | null>,
    scrollToMessage,
    registerPaneDragHandlers,
    paneDragEvents,
    summary,
    snapshot,
    switching,
    unreachable: transcriptUnreachable,
    live,
    liveReasoning,
    authWaits,
    error,
    seenError: seen.error,
    conversationError,
    loadOlderMessages: () => {
      const ref = selected.get();
      return ref === null ? Promise.resolve() : store.loadEarlierMessages(ref);
    },
    loadingOlderMessages: loadingEarlierMessages,
    busy: operation.pending,
    sending,
    acceptedMessageKey,
    providers,
    modelDiscovery: discovery,
    modelIntent,
    selectedModel,
    selectModel,
    nativeOptions,
    retryConversation: () => {
      const ref = selected.get();
      if (ref !== null) store.retryConversation(ref);
    },
    retryOffline: async () => {
      const ref = selected.peek();
      if (ref !== null) await store.retryUnreachable(ref);
    },
    refreshProviders: () => {
      discovery.invalidate();
      providerRevision.set(providerRevision.get() + 1);
    },
    clearError: () => {
      operation.error.set(null);
      stopError.set(null);
    },
    /** Local preview for an attachment of the optimistic bubble; null for a stored message. */
    attachmentPreviewUrl: (message: ConversationMessage, index: number): string | null => {
      if (!isOptimisticMessage(message)) return null;
      return optimistic.peek()?.previews[index]?.previewUrl ?? null;
    },
    send: async (outgoing: OutgoingMessage): Promise<SendOutcome> => {
      const { text, attachments, clientMessageId, previews } = outgoing;
      const current = serverSnapshot.peek();
      // The server queues a message sent during a run. Show it when the queue does, rather than
      // guessing here where it will land.
      const followUp =
        current !== null &&
        (current.conversation.executionStatus === "running" || current.live?.kind === "compacting");
      let settled = Promise.resolve();
      // One place clears the request flag: a listener that throws inside the batch, or a rejected
      // request, must not leave the composer claiming the send is still in flight.
      try {
        sending.set(true);
        Cell.batch(() => {
          if (followUp) return;
          clearOptimistic();
          settled = new Promise((settle) => {
            optimistic.set({
              targetKey: selectedKey.peek(),
              resolvedKey: null,
              clientMessageId,
              text,
              previews,
              createdAt: new Date().toISOString(),
              settle,
            });
          });
        });
        stoppedWhileSending = false;
        let sent = await sendMessage(text, attachments, clientMessageId);
        // A request can fail after the server stored the message; its event is then the
        // confirmation, and the request's error no longer applies.
        if (!sent && snapshotHasClientMessage(serverSnapshot.peek(), clientMessageId)) {
          operation.error.set(null);
          sent = true;
        }
        if (!sent) {
          clearOptimistic();
          // Treat Stop during a compaction-blocked send as cancellation, not a send error.
          if (stoppedWhileSending) operation.error.set(null);
        }
        return { sent, settled };
      } finally {
        sending.set(false);
      }
    },
    edit: (messageId: string, text: string, queued = false) =>
      withSelected(async (ref) => {
        if (queued) {
          await editQueuedMessage(ref.device, ref.id, messageId, text);
          return;
        }
        // The rerun uses the composer's model, as a send would, so picking another model after
        // a failure and resending the edit runs on the new one.
        const model = await selectedModel.get();
        await editConversationMessage(
          ref.device,
          ref.id,
          messageId,
          text,
          model,
          nativeOptions.get(),
        );
        providerRevision.set(providerRevision.get() + 1);
      }),
    branch: async (messageId: string) => {
      await withSelected(async (ref) => {
        const branch = await branchConversation(ref.device, ref.id, messageId);
        await open({ device: ref.device, id: branch.id });
      });
    },
    stop: async () => {
      const ref = selected.get();
      if (ref === null) return;
      if (sending.get()) stoppedWhileSending = true;
      try {
        await stopConversation(ref.device, ref.id);
      } catch (err) {
        stopError.set({ key: refKey(ref), message: errorMessage(err, "Could not stop work") });
      }
    },
    sendNow: async () => {
      await withSelected((ref) => sendQueuedNow(ref.device, ref.id));
    },
    // Cancelling a job must work while a send or edit is pending, so it bypasses the exclusive
    // operation gate. Failures reject so the job row can report them.
    cancelJob: async (jobId: string) => {
      const ref = selected.get();
      if (ref !== null) await cancelConversationJob(ref.device, ref.id, jobId);
    },
    cancelAuthWait: async (pluginId: string) => {
      const ref = selected.get();
      if (ref !== null) await cancelConversationAuthWait(ref.device, ref.id, pluginId);
    },
    removeQueued: async (messageId: string) => {
      await withSelected((ref) => deleteQueuedMessage(ref.device, ref.id, messageId));
    },
  };
}

/** Shared conversation list, split groups and drag controller for the sidebar and the chat
 * workspace, plus the primary pane: New Chat, the open chat, or one pane of a split. */
function useChatState() {
  const router = useRouter();
  const route = useCurrentRoute();
  const query = useRouteQuery();
  const clock = useVisibleClock(60_000);
  const { choices } = useDevices();

  const splitStore = createSplitChatStore();
  const splitGroups = splitStore.groups;

  const activeSplitId = Cell.derived((): string | null => {
    return route.get().params.get("splitId") ?? null;
  });
  const activeSplit = Cell.derived((): SplitGroup | null => {
    const id = activeSplitId.get();
    if (id === null) return null;
    return splitGroups.get().find((group) => group.id === id) ?? null;
  });
  const isSplitRoute = Cell.derived(() => activeSplit.get() !== null);

  /** The conversation the route opens outside a split; null on New Chat and on split routes. */
  const routeSelected = Cell.derived((): ConversationRef | null => {
    if (activeSplitId.get() !== null) return null;
    const params = route.get().params;
    const id = params.get("conversationId") ?? null;
    if (id === null) return null;
    return { device: params.get("device") ?? LOCAL_DEVICE, id };
  });
  const routeSelectedKey = Cell.derived(() => {
    const ref = routeSelected.get();
    return ref === null ? null : refKey(ref);
  });

  // The primary pane shows the routed chat, or New Chat. In a split it keeps the conversation it
  // already showed, so the same pane stays mounted while a chat becomes a split and back again;
  // a split opened from elsewhere starts with its first conversation there.
  let primaryKey: string | null = null;
  const primarySelected = Cell.derived((): ConversationRef | null => {
    const split = activeSplit.get();
    const next =
      split === null
        ? routeSelected.get()
        : (split.refs.find((ref) => refKey(ref) === primaryKey) ?? split.refs[0] ?? null);
    primaryKey = next === null ? null : refKey(next);
    return next;
  });

  const activeRefs = Cell.derived((): ConversationRef[] => {
    const split = activeSplit.get();
    const single = routeSelected.get();
    return split !== null ? split.refs : single !== null ? [single] : [];
  });

  const activeRemoteDevices = Cell.derived((): DeviceId[] => {
    const seen = new Set<DeviceId>();
    for (const ref of activeRefs.get()) {
      if (ref.device !== LOCAL_DEVICE) seen.add(ref.device);
    }
    return [...seen];
  });

  const focusedPaneIndex = Cell.source(0);
  let pendingFocusIndex: number | null = null;
  const setFocusedPane = (index: number) => {
    if (focusedPaneIndex.peek() !== index) focusedPaneIndex.set(index);
  };
  activeSplitId.listen(() => {
    focusedPaneIndex.set(pendingFocusIndex ?? 0);
    pendingFocusIndex = null;
  });
  activeSplit.listen((split) => {
    if (split !== null && focusedPaneIndex.peek() >= split.refs.length) {
      focusedPaneIndex.set(Math.max(0, split.refs.length - 1));
    }
  });
  const primaryFocused = Cell.derived(() => {
    const split = activeSplit.get();
    const primary = primarySelected.get();
    if (split === null || primary === null) return true;
    const key = refKey(primary);
    const index = split.refs.findIndex((ref) => refKey(ref) === key);
    return focusedPaneIndex.get() === Math.max(0, index);
  });

  // Missing-split recovery: if the URL points to a split ID that no longer exists, return home.
  const ensureSplitExists = () => {
    const id = activeSplitId.peek();
    if (id !== null && activeSplit.peek() === null) {
      void router.replace(chatPath(null));
    }
  };
  activeSplitId.listen(ensureSplitExists);
  onSetup(() => {
    ensureSplitExists();
  });

  // Every new-chat composer starts on this computer. A remote choice is temporary:
  // it applies only to this new chat, not the next one or a future app visit.
  const runOn = Cell.source<DeviceId>(LOCAL_DEVICE);
  const runOnChoice = Cell.derived((): DeviceId => {
    const device = runOn.get();
    if (device === LOCAL_DEVICE) return LOCAL_DEVICE;
    return choices.get().some((choice) => choice.id === device && !choice.unpaired)
      ? device
      : LOCAL_DEVICE;
  });
  routeSelected.listen((ref) => {
    // New chat is a fresh choice, never the last computer used for a previous chat.
    if (ref === null && activeSplitId.peek() === null) runOn.set(LOCAL_DEVICE);
  });

  // Reasoning streamed for each conversation's current model turn. Every running conversation
  // keeps its own text, so switching away and back shows the whole turn instead of splicing
  // the deltas from before and after the switch, and split panes never clobber each other.
  // Entries end with their model turn or run.
  const reasoningText = new Map<string, string>();
  // The stored reply that ends each conversation's streamed reasoning. The text stays until the
  // transcript shows that reply, so the work log's live step becomes the stored step in place
  // instead of unmounting while the reply is still being applied.
  const reasoningEndedBy = new Map<string, string>();
  const reasoningRevision = Cell.source(0);
  const setReasoning = (key: string, text: string | null) => {
    reasoningEndedBy.delete(key);
    if (text === null) {
      if (!reasoningText.delete(key)) return;
    } else {
      reasoningText.set(key, text);
    }
    reasoningRevision.set(reasoningRevision.peek() + 1);
  };
  const endReasoningWith = (key: string, messageId: string) => {
    if (!reasoningText.has(key)) return;
    reasoningEndedBy.set(key, messageId);
    reasoningRevision.set(reasoningRevision.peek() + 1);
  };
  /** One conversation's key on the computer whose socket delivered the event. */
  const eventKey = (device: DeviceId, conversationId: string) =>
    refKey({ device, id: conversationId });
  const localKey = (conversationId: string) => eventKey(LOCAL_DEVICE, conversationId);

  // The latest Message key acknowledged by the server. The composer clears a draft on this key
  // even before the HTTP response arrives.
  const accepted = Cell.source<AcceptedMessage | null>(null);
  const noteAcceptedMessage = (key: string, message: ConversationMessage | null | undefined) => {
    const messageKey = message?.clientMessageId;
    if (messageKey !== null && messageKey !== undefined) {
      accepted.set({ key, messageKey });
    }
  };

  const onChatEvent = <Type extends Extract<DesktopMessage, WithConversationId>["type"]>(
    type: Type,
    handler: (key: string, event: DesktopMessageOf<Type>) => void,
  ) => {
    const cid = (event: DesktopMessageOf<Type>) =>
      (event as unknown as WithConversationId).conversationId;
    onDesktopEvent(type, (event) => handler(localKey(cid(event)), event));
    // A paired computer's own stream arrives only while one of its conversations is open here.
    onDevicesEvent(activeRemoteDevices, type, (device, event) => {
      handler(eventKey(device, cid(event)), event);
    });
  };
  onChatEvent("model.started", (key) => setReasoning(key, null));
  onChatEvent("model.reasoning.delta", (key, event) =>
    setReasoning(key, (reasoningText.get(key) ?? "") + event.delta),
  );
  onChatEvent("execution.finished", (key) => setReasoning(key, null));
  onChatEvent("message.appended", (key, event) => {
    noteAcceptedMessage(key, event.message);
    // Each model turn gets its own reasoning step, so a stored reply ends the streamed text.
    if (event.message?.role === "assistant") endReasoningWith(key, event.message.id);
  });
  onChatEvent("queue.updated", (key, event) => {
    for (const message of event.queued ?? []) noteAcceptedMessage(key, message);
  });

  const handleConversationDeleted = (ref: ConversationRef) => {
    const currentSplitId = activeSplitId.peek();
    const currentSingle = routeSelected.peek();
    const { dissolvedIds, fallbackBySplit } = splitStore.pruneDeletedConversation(ref);
    if (currentSplitId !== null && dissolvedIds.includes(currentSplitId)) {
      const fallback = fallbackBySplit.get(currentSplitId) ?? null;
      void router.replace(chatPath(fallback));
      return;
    }
    if (currentSingle !== null && refKey(currentSingle) === refKey(ref)) {
      void router.replace(chatPath(null));
    }
  };

  const store = createChatStore({
    onConversationDeleted: handleConversationDeleted,
  });

  // Keep active transcripts synchronized across single and split routes.
  const syncActiveRefs = () => {
    store.setActiveRefs(activeRefs.peek());
  };
  activeRefs.listen(syncActiveRefs);
  syncActiveRefs();
  onSetup(() => {
    void store.refreshConversationSummaries();
  });

  const {
    conversationSummaries: conversations,
    offlineDevices,
    summariesError,
    hasMoreConversationSummaries: hasMore,
    loadingMoreConversationSummaries: loadingMore,
    loadMoreConversationSummaries,
    refreshConversationSummaries,
    conversationUpdated,
    conversationDeleted,
    indexedDevices,
  } = store;

  useChatCompletionSound(conversations);

  // Read acknowledgements belong to the device that owns the conversation. Remember the
  // acknowledged sequence until its event catches up, so a stale snapshot cannot resend it.
  const acknowledgedSeen = new Map<string, SeenMarker>();

  // Select conversations through route navigation.
  const open = async (ref: ConversationRef | null) => {
    primaryPane.clearError();
    await router.navigate(chatPath(ref));
  };

  const openSplit = async (splitId: string) => {
    primaryPane.clearError();
    await router.navigate(splitPath(splitId));
  };

  const separateSplit = (splitId: string) => {
    const currentSplit = activeSplit.peek();
    const isViewing = currentSplit?.id === splitId;
    const focusIdx = focusedPaneIndex.peek();
    const fallback = isViewing
      ? (currentSplit.refs[focusIdx] ?? currentSplit.refs[0] ?? null)
      : null;
    splitStore.separateSplit(splitId);
    if (isViewing) {
      void router.replace(chatPath(fallback));
    }
  };

  /** Take the pane at `index` out of the split on screen. */
  const removeFromSplit = (index: number) => {
    const split = activeSplit.peek();
    if (split === null) return;
    // Read focus before the commit: `activeSplit.listen` clamps it as the split shrinks.
    const focused = focusedPaneIndex.peek();
    splitStore.removeFromSplit(split.id, split.refs[index]);
    if (split.refs.length === 2) {
      // The split dissolves into the pane that is left.
      void router.replace(chatPath(split.refs[1 - index]));
      return;
    }
    // Panes after the removed one shift left; keep focus on the same conversation.
    if (focused > index) focusedPaneIndex.set(focused - 1);
  };

  const pendingDelete = Cell.source<PendingConversationDelete | null>(null);
  const deleteTask = Cell.task(async (target: PendingConversationDelete) => {
    await deleteConversation(target.ref.device, target.ref.id);
    conversationDeleted(target.ref);
    target.onDeleted?.();
    pendingDelete.set(null);
  });
  const requestDeleteConversation = (target: PendingConversationDelete) => {
    deleteTask.error.set(null);
    pendingDelete.set(target);
  };
  // Escape and Cancel both land here; a delete in flight keeps the dialog open.
  const closeDeleteConversation = () => {
    if (!deleteTask.pending.peek()) pendingDelete.set(null);
  };
  const confirmDeleteConversation = (target: PendingConversationDelete) => {
    void deleteTask.runWith(target);
  };

  const handleSnapDrop = (ref: ConversationRef, target: SnapTarget) => {
    if (target.kind === "open") {
      void open(ref);
      return;
    }
    if (target.total === 2) {
      const openRef = routeSelected.peek();
      if (openRef === null || refKey(openRef) === refKey(ref)) {
        void open(ref);
        return;
      }
      const refs = target.slot === 0 ? [ref, openRef] : [openRef, ref];
      const group = splitStore.createSplit(refs);
      if (group === null) return;
      pendingFocusIndex = target.slot;
      void openSplit(group.id);
      return;
    }
    const split = activeSplit.peek();
    if (split !== null && splitStore.insertIntoSplit(split.id, ref, target.slot) !== null) {
      focusedPaneIndex.set(target.slot);
    }
  };

  const pinnedCount = Cell.derived(
    () =>
      conversations.get().filter((row) => row.conversation.pinnedAt !== null).length +
      splitGroups.get().filter((group) => group.pinnedAt !== null).length,
  );

  const drag = useChatDrag({
    pinnedCount,
    routeSelected,
    activeSplit,
    conversationUpdated,
    setSplitPinned: splitStore.setPinned,
    onSnapDrop: handleSnapDrop,
  });

  // A single chat keeps its selected step in the URL so links and history restore it. In a split
  // every pane keeps its own, so one pane's inspector never opens in another.
  const urlStep = query.get("step");
  const splitStep = Cell.source<string | null>(null);
  activeSplitId.listen(() => splitStep.set(null));
  const primaryStep = Cell.derived(() => (isSplitRoute.get() ? splitStep.get() : urlStep.get()));
  const setPrimaryStep = (stepId: string | null) => {
    if (isSplitRoute.peek()) splitStep.set(stepId);
    else if (stepId === null) void query.delete("step");
    else void query.set("step", stepId);
  };

  const primaryPane = usePaneController({
    store,
    selected: primarySelected,
    runOnChoice,
    paneMode: Cell.derived((): "single" | "split" => (isSplitRoute.get() ? "split" : "single")),
    paneFocused: primaryFocused,
    reasoningText,
    reasoningEndedBy,
    reasoningRevision,
    accepted,
    acknowledgedSeen,
    open,
    selectedStep: primaryStep,
    setSelectedStep: setPrimaryStep,
  });

  // Sidebar errors include list loads and the background read marker.
  const listError = Cell.derived(
    () => summariesError.get() ?? primaryPane.seenError.get()?.message ?? null,
  );

  return {
    // Shared primitives a secondary split pane builds its own controller from.
    _internal: {
      store,
      runOnChoice,
      reasoningText,
      reasoningEndedBy,
      reasoningRevision,
      accepted,
      acknowledgedSeen,
      open,
    },
    // App-wide state
    conversations,
    offlineDevices,
    clock,
    listError,
    hasMoreChats: hasMore,
    loadingMoreChats: loadingMore,
    loadMoreChats: () => void loadMoreConversationSummaries(),
    refreshConversationSummaries,
    conversationUpdated,
    conversationDeleted,
    indexedDevices,
    runOn,
    startNew: () => void open(null),
    select: (ref: ConversationRef) => void open(ref),
    openSplit: (splitId: string) => void openSplit(splitId),
    // Split chat state & actions
    routeSelected,
    routeSelectedKey,
    splitGroups,
    activeSplitId,
    activeSplit,
    focusedPaneIndex,
    setFocusedPane,
    setSplitRatios: splitStore.setRatios,
    setSplitPinned: splitStore.setPinned,
    separateSplit,
    removeFromSplit,
    pendingDelete,
    deletingConversation: deleteTask.pending,
    deleteConversationError: deleteTask.error,
    requestDeleteConversation,
    closeDeleteConversation,
    confirmDeleteConversation,
    drag,
    // The pane this scope belongs to: the primary pane here, a split pane under ChatPaneProvider.
    ...primaryPane,
  };
}

type ChatState = ReturnType<typeof useChatState>;
const ChatScope = createScope<ChatState>("Chat");

export function ChatProvider(props: ChatProviderProps) {
  const { children } = props;
  const chatValue = useChatState();
  return <ChatScope.Provider value={chatValue}>{children}</ChatScope.Provider>;
}

interface ChatPaneProviderProps {
  /** Conversation owned by this secondary split pane, or null for the primary pane, which keeps
   * the enclosing root scope. */
  conversation: ConversationRef | null;
  /** Whether this pane currently owns keyboard/composer focus. */
  focused: Cell<boolean>;
  /** Layout mode for this pane; defaults to `"split"` for split panes. */
  mode?: "single" | "split";
  children: JSX.Children;
}

/** Shadow `ChatScope` for a secondary split pane, so every `useChat()` consumer inside it reads
 * and mutates that conversation. The primary chat pane uses the root scope directly, so each open
 * conversation has exactly one controller. */
export function ChatPaneProvider(props: ChatPaneProviderProps) {
  const { conversation, focused, mode = "split", children } = props;
  if (conversation === null) return <>{children}</>;
  const parent = useScopeContext(ChatScope);
  const selectedStep = Cell.source<string | null>(null);
  const pane = usePaneController({
    store: parent._internal.store,
    selected: Cell.source<ConversationRef | null>(conversation),
    runOnChoice: parent._internal.runOnChoice,
    paneMode: Cell.source<"single" | "split">(mode),
    paneFocused: focused,
    reasoningText: parent._internal.reasoningText,
    reasoningEndedBy: parent._internal.reasoningEndedBy,
    reasoningRevision: parent._internal.reasoningRevision,
    accepted: parent._internal.accepted,
    acknowledgedSeen: parent._internal.acknowledgedSeen,
    open: parent._internal.open,
    selectedStep,
    setSelectedStep: (stepId) => selectedStep.set(stepId),
  });

  const value: ChatState = { ...parent, ...pane };
  return <ChatScope.Provider value={value}>{children}</ChatScope.Provider>;
}

export function useChat() {
  return useScopeContext(ChatScope);
}
