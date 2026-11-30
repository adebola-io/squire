import * as v from "valibot";

/**
 * Runtime-validated shapes for everything the server sends the chat UI.
 * These schemas are the single source of truth: TypeScript types below are
 * derived from them, events are validated once at the socket boundary, and
 * the four sync-engine fetches are validated on receipt. Anything else is a
 * type error at compile time or a loud, logged drop at runtime — never a
 * silent `undefined` deep in a view.
 *
 * Contracts: `server/src/conversations/{mod,events,artifacts}.rs`,
 * `server/src/providers/types.rs`, `server/src/routines/`.
 * Objects strip unknown keys, so the server can add fields without breaking
 * old clients; wrong types or missing required fields fail loudly.
 */

const ModelRefSchema = v.object({ profileId: v.string(), modelId: v.string() });
export type ModelRef = v.InferOutput<typeof ModelRefSchema>;

const ConversationUsageSchema = v.object({
  input: v.number(),
  output: v.number(),
  cachedRead: v.number(),
  cachedWrite: v.number(),
});
export type ConversationUsage = v.InferOutput<typeof ConversationUsageSchema>;

const MessageAttachmentSchema = v.object({
  index: v.number(),
  hash: v.string(),
  name: v.string(),
  mimeType: v.string(),
  bytes: v.number(),
  width: v.optional(v.nullable(v.number())),
  height: v.optional(v.nullable(v.number())),
});
export type MessageAttachment = v.InferOutput<typeof MessageAttachmentSchema>;

const ToolCallStatusSchema = v.picklist([
  "pending",
  "running",
  "completed",
  "error",
  "skipped",
  "interrupted",
  "cancelled",
  "rejected",
]);
export type ToolCallStatus = v.InferOutput<typeof ToolCallStatusSchema>;

const ConversationToolCallSchema = v.object({
  id: v.string(),
  messageId: v.string(),
  callId: v.string(),
  tool: v.string(),
  label: v.string(),
  pluginId: v.nullable(v.string()),
  action: v.optional(v.nullable(v.string())),
  command: v.optional(v.nullable(v.string())),
  args: v.unknown(),
  result: v.unknown(),
  status: ToolCallStatusSchema,
  mutative: v.boolean(),
  error: v.nullable(v.string()),
  startedAt: v.nullable(v.string()),
  finishedAt: v.nullable(v.string()),
  durationMs: v.nullable(v.number()),
});
export type ConversationToolCall = v.InferOutput<typeof ConversationToolCallSchema>;

const ConversationContentPartSchema = v.union([
  v.object({ type: v.literal("text"), text: v.string() }),
  v.object({
    type: v.literal("reasoning"),
    opaque: v.optional(v.unknown()),
    text: v.optional(v.string()),
  }),
  v.object({ type: v.literal("image"), url: v.string() }),
  v.object({ type: v.literal("providerState"), data: v.unknown() }),
  v.object({
    type: v.literal("toolCall"),
    id: v.string(),
    name: v.string(),
    args: v.unknown(),
  }),
  v.object({
    type: v.literal("toolResult"),
    callId: v.string(),
    content: v.string(),
    isError: v.boolean(),
  }),
]);
export type ConversationContentPart = v.InferOutput<typeof ConversationContentPartSchema>;

const RoutineWakeEventSchema = v.object({
  eventType: v.string(),
  subject: v.optional(v.nullable(v.string()), null),
  occurredAt: v.string(),
  summary: v.optional(v.nullable(v.string()), null),
});
export type RoutineWakeEvent = v.InferOutput<typeof RoutineWakeEventSchema>;

const RoutineWakeInfoSchema = v.object({
  routineName: v.string(),
  runId: v.string(),
  fired: v.string(),
  instruction: v.string(),
  readOnly: v.boolean(),
  events: v.optional(v.array(RoutineWakeEventSchema), []),
});

const ConversationModeSchema = v.picklist(["ongoing", "separate"]);
export type ConversationMode = v.InferOutput<typeof ConversationModeSchema>;

const ConversationMessageSchema = v.object({
  id: v.string(),
  clientMessageId: v.nullable(v.string()),
  epochId: v.nullable(v.string()),
  seq: v.nullable(v.number()),
  role: v.picklist(["user", "assistant", "system"]),
  /** Opening message that started a routine run (`source = 'trigger'`). */
  routineWake: v.optional(v.boolean(), false),
  /** Parsed display details for a routine opening bubble. */
  routineWakeInfo: v.optional(v.nullable(RoutineWakeInfoSchema), null),
  /** Background jobs whose results opened this turn; Squire wrote it, not the user. */
  finishedJobs: v.optional(
    v.array(
      v.object({ id: v.string(), label: v.string(), status: v.picklist(["completed", "error"]) }),
    ),
    [],
  ),
  createdAt: v.string(),
  responseStartedAt: v.nullable(v.string()),
  model: v.nullable(ModelRefSchema),
  parts: v.array(ConversationContentPartSchema),
  usage: v.nullable(ConversationUsageSchema),
  status: v.picklist(["complete", "queued"]),
  toolCalls: v.optional(v.array(ConversationToolCallSchema)),
  attachments: v.array(MessageAttachmentSchema),
  editable: v.boolean(),
  hasReasoning: v.boolean(),
  joinedRun: v.boolean(),
});
export type ConversationMessage = v.InferOutput<typeof ConversationMessageSchema>;

const ExecutionStatusSchema = v.picklist(["idle", "running", "stopped", "error", "interrupted"]);
export type ExecutionStatus = v.InferOutput<typeof ExecutionStatusSchema>;

const ConversationKindSchema = v.picklist(["chat", "temp_branch"]);

const DesktopConversationSchema = v.object({
  rev: v.number(),
  activeEpochStartSeq: v.number(),
  lastSeq: v.number(),
  id: v.string(),
  kind: v.optional(ConversationKindSchema, "chat"),
  title: v.string(),
  titleSource: v.picklist(["none", "auto", "user"]),
  createdAt: v.string(),
  updatedAt: v.string(),
  pinnedAt: v.optional(v.nullable(v.string()), null),
  currentModel: v.nullable(ModelRefSchema),
  executionStatus: ExecutionStatusSchema,
  executionStartedAt: v.nullable(v.string()),
  executionError: v.nullable(v.string()),
  preview: v.nullable(v.string()),
  titleHighlight: v.nullable(v.string()),
  matchExcerpt: v.nullable(v.string()),
  lastSeenSeq: v.number(),
  unread: v.boolean(),
  branchedFromConversation: v.nullable(v.string()),
  branchedFromMessage: v.nullable(v.string()),
  /** Present on Antigravity chats: whether the chat can take another turn. */
  acpContinuable: v.optional(v.boolean()),
  /** Owning routine metadata, if this conversation belongs to a routine. */
  routineId: v.optional(v.nullable(v.string()), null),
  routineName: v.optional(v.nullable(v.string()), null),
  routineMode: v.optional(v.nullable(ConversationModeSchema), null),
  routineDeleted: v.optional(v.boolean(), false),
});
export type DesktopConversation = v.InferOutput<typeof DesktopConversationSchema>;

const ConversationJobSchema = v.object({
  id: v.string(),
  action: v.string(),
  label: v.string(),
  pluginId: v.nullable(v.string()),
  state: v.picklist(["running", "completed", "error", "cancelled", "interrupted"]),
  startedAt: v.string(),
  finishedAt: v.nullable(v.string()),
});
export type ConversationJob = v.InferOutput<typeof ConversationJobSchema>;

const LiveActivitySchema = v.union([
  v.object({ kind: v.literal("thinking") }),
  v.object({ kind: v.literal("compacting") }),
  v.object({
    kind: v.literal("tool"),
    toolCallId: v.string(),
    tool: v.string(),
    label: v.string(),
    pluginId: v.nullable(v.string()),
  }),
]);
export type LiveActivity = v.InferOutput<typeof LiveActivitySchema>;

export const PluginConnectionKindSchema = v.picklist(["oauth", "pairing"]);
export type PluginConnectionKind = v.InferOutput<typeof PluginConnectionKindSchema>;

export const PluginConnectionStateSchema = v.picklist(["connected", "disconnected", "expired"]);
export type PluginConnectionState = v.InferOutput<typeof PluginConnectionStateSchema>;

export const ActiveAuthPromptSchema = v.object({
  pluginId: v.string(),
  pluginName: v.string(),
  /** `mcp_oauth`: an installed HTTP MCP server's own sign-in expired. */
  kind: v.picklist([...PluginConnectionKindSchema.options, "mcp_oauth"]),
  reason: v.string(),
});
export type ActiveAuthPrompt = v.InferOutput<typeof ActiveAuthPromptSchema>;

const ConversationSnapshotSchema = v.object({
  conversation: DesktopConversationSchema,
  messages: v.array(ConversationMessageSchema),
  queued: v.array(ConversationMessageSchema),
  jobs: v.array(ConversationJobSchema),
  live: v.nullable(LiveActivitySchema),
  authWaits: v.array(ActiveAuthPromptSchema),
  nextBefore: v.nullable(v.number()),
  revision: v.number(),
});
export type ConversationSnapshot = v.InferOutput<typeof ConversationSnapshotSchema>;

const ConversationListResponseSchema = v.object({
  conversations: v.array(DesktopConversationSchema),
  revisions: v.record(v.string(), v.number()),
  nextCursor: v.nullable(v.string()),
});
export type ConversationListResponse = v.InferOutput<typeof ConversationListResponseSchema>;

const MessagePageSchema = v.object({
  messages: v.array(ConversationMessageSchema),
  nextBefore: v.nullable(v.number()),
});
export type MessagePage = v.InferOutput<typeof MessagePageSchema>;

/** Shared envelope the server attaches to conversation events. */
const conversationEnvelopeEntries = {
  conversationId: v.string(),
  revision: v.optional(v.number()),
  conversation: v.optional(v.nullable(DesktopConversationSchema)),
  message: v.optional(v.nullable(ConversationMessageSchema)),
  toolCall: v.optional(v.nullable(ConversationToolCallSchema)),
  queued: v.optional(v.array(ConversationMessageSchema)),
  jobs: v.optional(v.array(ConversationJobSchema)),
  live: v.optional(v.nullable(LiveActivitySchema)),
  authWaits: v.optional(v.array(ActiveAuthPromptSchema)),
};

function conversationEvent<Type extends string>(type: Type) {
  return v.object({ type: v.literal(type), ...conversationEnvelopeEntries });
}

const ExecutionFinishedStatusSchema = v.picklist(["completed", "stopped", "error"]);
export type ExecutionFinishedStatus = v.InferOutput<typeof ExecutionFinishedStatusSchema>;

const conversationEventSchemas = [
  conversationEvent("model.started"),
  conversationEvent("model.finished"),
  conversationEvent("execution.started"),
  v.object({
    type: v.literal("execution.finished"),
    status: ExecutionFinishedStatusSchema,
    ...conversationEnvelopeEntries,
  }),
  conversationEvent("conversation.updated"),
  conversationEvent("message.appended"),
  conversationEvent("queue.updated"),
  conversationEvent("tool.started"),
  conversationEvent("tool.updated"),
  conversationEvent("tool.finished"),
  conversationEvent("tool.auth_updated"),
  conversationEvent("compaction.updated"),
  conversationEvent("transcript.replaced"),
] as const;

export const CONVERSATION_EVENTS = conversationEventSchemas.map(
  (schema) => schema.entries.type.literal,
);

/** One row of another computer's conversation list; a null conversation removes the row. */
const RemoteConversationEntrySchema = v.object({
  id: v.string(),
  revision: v.number(),
  conversation: v.nullable(DesktopConversationSchema),
});
export type RemoteConversationEntry = v.InferOutput<typeof RemoteConversationEntrySchema>;

/** Another computer's conversation rows, as the controller's index holds them. `reset` means
 * they replace that computer's whole list.
 */
const RemoteConversationsEventSchema = v.object({
  type: v.literal("remote.conversations"),
  device: v.string(),
  reset: v.optional(v.boolean()),
  entries: v.array(RemoteConversationEntrySchema),
});
export type RemoteConversationsEvent = v.InferOutput<typeof RemoteConversationsEventSchema>;

/** Another computer's thread summary, as that computer describes it. */
export const IndexedThreadSummarySchema = v.object({
  cursorId: v.string(),
  id: v.string(),
  startedAt: v.string(),
  lastActivityAt: v.string(),
  title: v.string(),
  client: v.string(),
  errorCount: v.number(),
  entryCount: v.number(),
  workingRemainingMs: v.nullable(v.number()),
});
export type IndexedThreadSummary = v.InferOutput<typeof IndexedThreadSummarySchema>;

/** One row of another computer's Connection list; a null thread removes the row. */
const RemoteThreadEntrySchema = v.object({
  id: v.string(),
  revision: v.number(),
  thread: v.nullable(IndexedThreadSummarySchema),
  /** Unix milliseconds, or null while nothing is running there. */
  workingUntil: v.nullable(v.number()),
});
export type RemoteThreadEntry = v.InferOutput<typeof RemoteThreadEntrySchema>;

/** Another computer's thread rows, as the controller's index holds them. */
const RemoteThreadsEventSchema = v.object({
  type: v.literal("remote.threads"),
  device: v.string(),
  reset: v.optional(v.boolean()),
  entries: v.array(RemoteThreadEntrySchema),
});
export type RemoteThreadsEvent = v.InferOutput<typeof RemoteThreadsEventSchema>;

/** The indexed computers, or their state, changed. What they are now is read from the index. */
const RemoteDevicesEventSchema = v.object({ type: v.literal("remote.devices") });
export type RemoteDevicesEvent = v.InferOutput<typeof RemoteDevicesEventSchema>;

/* --- Routines. Contract: `server/src/routines/{types,store,events_runtime}.rs`. --- */

const RoutineStateSchema = v.picklist(["active", "paused", "archived"]);

const RoutineTabSchema = v.picklist(["active", "archived"]);
export type RoutineTab = v.InferOutput<typeof RoutineTabSchema>;

const RunOutcomeSchema = v.picklist(["finished", "failed", "stopped"]);

const RoutineRunSchema = v.object({
  id: v.string(),
  routineId: v.string(),
  conversationId: v.string(),
  wakeMessageId: v.nullable(v.string()),
  subjectId: v.nullable(v.string()),
  startedAt: v.string(),
  endedAt: v.nullable(v.string()),
  durationMs: v.nullable(v.number()),
  outcome: v.nullable(RunOutcomeSchema),
  error: v.nullable(v.string()),
});

const ConversationRunSchema = v.object({
  id: v.string(),
  routineId: v.string(),
  wakeMessageId: v.nullable(v.string()),
  whatFired: v.string(),
  startedAt: v.string(),
  endedAt: v.nullable(v.string()),
  outcome: v.nullable(RunOutcomeSchema),
  error: v.nullable(v.string()),
});
export type ConversationRun = v.InferOutput<typeof ConversationRunSchema>;

export const ConversationRunsResponseSchema = v.object({
  runs: v.array(ConversationRunSchema),
});

const WeekdayCodeSchema = v.picklist(["MO", "TU", "WE", "TH", "FR", "SA", "SU"]);
export type WeekdayCode = v.InferOutput<typeof WeekdayCodeSchema>;

const FilterOperatorSchema = v.picklist([
  "is",
  "is_not",
  "is_any_of",
  "is_none_of",
  "matches",
  "contains",
]);
export type FilterOperator = v.InferOutput<typeof FilterOperatorSchema>;

const OnceSpecSchema = v.object({ date: v.string(), time: v.string() });

const ScheduleSpecSchema = v.object({
  frequency: v.picklist(["daily", "weekly", "monthly"]),
  interval: v.number(),
  /** Anchor date that multi-day/week/month intervals count from. */
  date: v.string(),
  time: v.string(),
  weekdays: v.optional(v.array(WeekdayCodeSchema)),
  monthDay: v.optional(v.number()),
  ending: v.picklist(["never", "on_date", "after_count"]),
  endDate: v.optional(v.string()),
  endCount: v.optional(v.number()),
});
export type ScheduleSpec = v.InferOutput<typeof ScheduleSpecSchema>;

const EventFilterRuleSchema = v.object({
  field: v.string(),
  label: v.string(),
  operator: FilterOperatorSchema,
  values: v.array(v.string()),
});

const EventTriggerSpecSchema = v.object({
  pluginId: v.string(),
  pluginName: v.string(),
  eventType: v.string(),
  eventName: v.string(),
  pollIntervalSeconds: v.optional(v.number()),
  filters: v.array(EventFilterRuleSchema),
});
export type EventTriggerSpec = v.InferOutput<typeof EventTriggerSpecSchema>;

const triggerSpecs = {
  at: v.object({ kind: v.literal("at"), spec: OnceSpecSchema }),
  recurring: v.object({ kind: v.literal("recurring"), spec: ScheduleSpecSchema }),
  event: v.object({ kind: v.literal("event"), spec: EventTriggerSpecSchema }),
  appLaunch: v.object({ kind: v.literal("app_launch") }),
};
/** A trigger's kind and spec, as saved and as sent to the server. */
export type TriggerSpec = v.InferOutput<(typeof triggerSpecs)[keyof typeof triggerSpecs]>;
export type TriggerInput = TriggerSpec & { timezone?: string | null };

const triggerRecordFields = {
  id: v.string(),
  timezone: v.nullable(v.string()),
  armed: v.boolean(),
  nextFireAt: v.nullable(v.string()),
  lastFiredAt: v.nullable(v.string()),
  firedCount: v.number(),
  summary: v.string(),
  errorKind: v.nullable(
    v.picklist(["plugin_disabled", "auth_required", "plugin_removed", "transient"]),
  ),
  lastError: v.nullable(v.string()),
};
const TriggerRecordSchema = v.variant("kind", [
  v.object({ ...triggerSpecs.at.entries, ...triggerRecordFields }),
  v.object({ ...triggerSpecs.recurring.entries, ...triggerRecordFields }),
  v.object({ ...triggerSpecs.event.entries, ...triggerRecordFields }),
  v.object({ ...triggerSpecs.appLaunch.entries, ...triggerRecordFields }),
]);
export type TriggerRecord = v.InferOutput<typeof TriggerRecordSchema>;

const EventDeliveryModeSchema = v.picklist(["poll", "push", "webhook"]);

const EventOptionSchema = v.object({
  id: v.string(),
  name: v.string(),
  description: v.string(),
  /** `null` when the event needs an always-on webhook receiver. */
  delivery: v.nullable(EventDeliveryModeSchema),
  minPollIntervalSeconds: v.number(),
  defaultPollIntervalSeconds: v.number(),
  subjectLabel: v.optional(v.nullable(v.string()), null),
  filters: v.array(
    v.object({
      name: v.string(),
      label: v.string(),
      kind: v.picklist(["enum", "glob", "boolean", "text", "date"]),
      options: v.array(v.string()),
      operators: v.array(v.object({ value: FilterOperatorSchema, label: v.string() })),
      dynamicValues: v.boolean(),
      placeholder: v.nullable(v.string()),
    }),
  ),
});
export type EventOption = v.InferOutput<typeof EventOptionSchema>;
export type EventFilterField = EventOption["filters"][number];

export const RoutineRecordSchema = v.object({
  id: v.string(),
  name: v.string(),
  instruction: v.string(),
  conversationMode: ConversationModeSchema,
  readOnly: v.boolean(),
  state: RoutineStateSchema,
  model: ModelRefSchema,
  nextFireAt: v.nullable(v.string()),
  lastRanAt: v.nullable(v.string()),
  needsAttention: v.boolean(),
  createdAt: v.string(),
  updatedAt: v.string(),
  rev: v.number(),
  triggers: v.array(TriggerRecordSchema),
  runs: v.optional(v.array(RoutineRunSchema)),
});
export type RoutineRecord = v.InferOutput<typeof RoutineRecordSchema>;

export const RoutineListResponseSchema = v.object({
  routines: v.array(RoutineRecordSchema),
  total: v.number(),
  nextOffset: v.nullable(v.number()),
});
export type RoutineListResponse = v.InferOutput<typeof RoutineListResponseSchema>;

/** One row of another computer's routines list; a null routine removes the row. */
const RemoteRoutineEntrySchema = v.object({
  id: v.string(),
  revision: v.number(),
  routine: v.nullable(RoutineRecordSchema),
});

/** Another computer's routine rows, as the controller's index holds them. */
const RemoteRoutinesEventSchema = v.object({
  type: v.literal("remote.routines"),
  device: v.string(),
  reset: v.optional(v.boolean()),
  entries: v.array(RemoteRoutineEntrySchema),
});

export const EventSourcesResponseSchema = v.object({
  sources: v.array(
    v.object({
      pluginId: v.string(),
      pluginName: v.string(),
      themeColor: v.string(),
      enabled: v.boolean(),
      events: v.array(EventOptionSchema),
    }),
  ),
});
export type EventSourcesResponse = v.InferOutput<typeof EventSourcesResponseSchema>;
export type EventSourceView = EventSourcesResponse["sources"][number];

export const NotificationRecordSchema = v.object({
  id: v.string(),
  kind: v.picklist(["routine_run_finished", "routine_run_failed", "routine_needs_attention"]),
  routineId: v.string(),
  /** The run's conversation; null when the routine could not start a run. */
  conversationId: v.nullable(v.string()),
  title: v.string(),
  body: v.nullable(v.string()),
  createdAt: v.string(),
});
export type NotificationRecord = v.InferOutput<typeof NotificationRecordSchema>;

const DesktopMessageSchema = v.variant("type", [
  ...conversationEventSchemas,
  v.object({
    type: v.literal("model.reasoning.delta"),
    conversationId: v.string(),
    delta: v.string(),
  }),
  v.object({
    type: v.literal("plugin.connection.updated"),
    pluginId: v.string(),
    state: PluginConnectionStateSchema,
  }),
  v.object({ type: v.literal("activity"), threadId: v.optional(v.string()) }),
  v.object({ type: v.literal("resync") }),
  v.object({
    type: v.literal("marketplace.operations"),
    operation: v.object({
      id: v.string(),
      integrationId: v.string(),
      status: v.picklist(["queued", "running", "cancelling", "succeeded", "failed", "cancelled"]),
      phase: v.string(),
      percent: v.nullable(v.number()),
      error: v.nullable(v.string()),
      createdAt: v.number(),
      finishedAt: v.nullable(v.number()),
    }),
  }),
  v.object({ type: v.literal("plugins.changed") }),
  v.object({ type: v.literal("acp.changed"), profileId: v.string() }),
  v.object({ type: v.literal("account") }),
  v.object({
    type: v.literal("update.status"),
    status: v.object({
      currentVersion: v.string(),
      latestVersion: v.nullable(v.string()),
      updateAvailable: v.boolean(),
      canUpdate: v.boolean(),
      state: v.picklist([
        "idle",
        "checking",
        "downloading",
        "installing",
        "restarting",
        "restart_required",
        "failed",
      ]),
      percent: v.nullable(v.number()),
      error: v.nullable(v.string()),
      checkedAt: v.nullable(v.string()),
    }),
  }),
  v.object({ type: v.literal("remote") }),
  v.object({ type: v.literal("ssh") }),
  v.object({
    type: v.literal("browser.tabs.changed"),
    scope: v.optional(v.string()),
    metadataOnly: v.optional(v.boolean()),
  }),
  v.object({
    type: v.literal("routine.updated"),
    routineId: v.string(),
    routine: v.nullable(RoutineRecordSchema),
  }),
  v.object({
    type: v.literal("notification.created"),
    notification: NotificationRecordSchema,
  }),
  v.object({ type: v.literal("connection.opened") }),
  // The controller's index of the other computers. Never sent down a tunnel.
  RemoteConversationsEventSchema,
  RemoteThreadsEventSchema,
  RemoteRoutinesEventSchema,
  RemoteDevicesEventSchema,
]);
export type DesktopMessage = v.InferOutput<typeof DesktopMessageSchema>;

/** Every conversation-scoped event carries the synchronization envelope. */
export type ConversationEvent = Exclude<
  Extract<DesktopMessage, { conversationId: string }>,
  { type: "model.reasoning.delta" }
>;

/** Narrow a desktop event by its type tag. */
export type DesktopMessageOf<Type extends DesktopMessage["type"]> = Extract<
  DesktopMessage,
  { type: Type }
>;

/** The locally synthesized reconnect event. */
export type ConnectionOpenedEvent = DesktopMessageOf<"connection.opened">;

/**
 * DOM delivery vehicle for a validated socket message. The DOM type string is
 * the message type, so existing per-type listeners keep working; receivers
 * narrow with instanceof and read an exact payload — no casts, no `detail`.
 */
export class DesktopEvent extends Event {
  constructor(readonly message: DesktopMessage) {
    super(message.type);
  }
}

/**
 * Validate one inbound socket message. Throws a loud error naming the bad
 * field; callers log and drop the message without touching state.
 */
export function parseDesktopMessage(data: unknown): DesktopMessage {
  return v.parse(DesktopMessageSchema, data);
}

export {
  ConversationJobSchema,
  ConversationListResponseSchema,
  ConversationMessageSchema,
  ConversationSnapshotSchema,
  ConversationToolCallSchema,
  DesktopConversationSchema,
  LiveActivitySchema,
  MessagePageSchema,
  ModelRefSchema,
  RemoteConversationsEventSchema,
  RemoteDevicesEventSchema,
  RemoteRoutinesEventSchema,
  RemoteThreadsEventSchema,
};
