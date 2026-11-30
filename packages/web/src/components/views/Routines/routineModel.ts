import type {
  ConversationMode,
  EventSourceView,
  RoutineRecord,
  TriggerInput,
  TriggerRecord,
} from "@/platform/desktopEvents";

/** Converts a saved `TriggerRecord` into the wire `TriggerInput` shape for editing. */
export function triggerInputOf(trigger: TriggerRecord): TriggerInput {
  const timezone = trigger.timezone ?? undefined;
  switch (trigger.kind) {
    case "at":
      return { kind: "at", spec: trigger.spec, timezone };
    case "recurring":
      return { kind: "recurring", spec: trigger.spec, timezone };
    case "event":
      return { kind: "event", spec: trigger.spec, timezone };
    case "app_launch":
      return { kind: "app_launch", timezone };
  }
}

export function triggersSummary(routine: RoutineRecord): string {
  const parts = routine.triggers.map((t) => t.summary).filter(Boolean);
  return parts.length > 0 ? parts.join(" · ") : "No triggers";
}

/** Finds the first subject label among the given trigger inputs, using the loaded event sources. */
export function subjectLabelForTriggers(
  triggers: readonly TriggerInput[],
  sources: readonly EventSourceView[],
): string | null {
  for (const trigger of triggers) {
    if (trigger.kind !== "event") continue;
    const source = sources.find((s) => s.pluginId === trigger.spec.pluginId);
    const event = source?.events.find((e) => e.id === trigger.spec.eventType);
    const label = event?.subjectLabel?.trim();
    if (label) return label;
  }
  return null;
}

/** Human label for `separate` mode in the routine sheet (§7.3). */
export function separateModeTitle(subjectLabel: string | null): string {
  return subjectLabel
    ? `A separate conversation per ${subjectLabel}`
    : "A separate conversation per run";
}

/** Human summary of a routine's fixed conversation mode & read-only settings. */
export function conversationModeSummary(
  mode: ConversationMode,
  subjectLabel: string | null,
): string {
  return mode === "ongoing" ? "One ongoing conversation" : separateModeTitle(subjectLabel);
}
