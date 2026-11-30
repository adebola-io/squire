import type {
  EventOption,
  EventTriggerSpec,
  FilterOperator,
  TriggerInput,
} from "@/platform/desktopEvents";

export interface EventFilterDraft {
  key: string;
  field: string;
  label: string;
  operator: FilterOperator;
  /** Comma-separated values; a blank row is no filter. */
  rawValue: string;
}

export interface EventTriggerDraft {
  pluginId: string;
  pluginName: string;
  eventType: string;
  eventName: string;
  pollIntervalSeconds: number | null;
  filters: EventFilterDraft[];
}

export interface PollIntervalOption {
  seconds: number;
  label: string;
}

const POLL_INTERVAL_OPTIONS: PollIntervalOption[] = [
  { seconds: 60, label: "1 min" },
  { seconds: 300, label: "5 min" },
  { seconds: 900, label: "15 min" },
  { seconds: 3600, label: "1 hour" },
];

/** The polling cadences an event allows. */
export function pollIntervalOptions(event: EventOption): PollIntervalOption[] {
  return POLL_INTERVAL_OPTIONS.filter((option) => option.seconds >= event.minPollIntervalSeconds);
}

/** Picks the closest allowed Select cadence for an event's default or saved interval. */
export function normalizePollInterval(event: EventOption, seconds?: number | null): number {
  const options = pollIntervalOptions(event);
  const target = seconds ?? event.defaultPollIntervalSeconds;
  const exact = options.find((option) => option.seconds === target);
  if (exact) return exact.seconds;
  const next = options.find((option) => option.seconds >= target);
  return next?.seconds ?? options[options.length - 1]?.seconds ?? target;
}

export function formatEventDeliveryBadge(event: EventOption): string | null {
  return event.delivery === null ? "Not supported" : null;
}

export function eventDraftOf(spec: EventTriggerSpec): EventTriggerDraft {
  return {
    pluginId: spec.pluginId,
    pluginName: spec.pluginName,
    eventType: spec.eventType,
    eventName: spec.eventName,
    pollIntervalSeconds: spec.pollIntervalSeconds ?? null,
    filters: spec.filters.map((rule, idx) => ({
      key: `f-${idx}-${rule.field}`,
      field: rule.field,
      label: rule.label,
      operator: rule.operator,
      rawValue: rule.values.join(", "),
    })),
  };
}

export function eventDraftToTriggerInput(draft: EventTriggerDraft): TriggerInput {
  const filters = draft.filters
    .map((row) => ({
      field: row.field,
      label: row.label,
      operator: row.operator,
      values: row.rawValue
        .split(",")
        .map((value) => value.trim())
        .filter((value) => value.length > 0),
    }))
    .filter((rule) => rule.values.length > 0);
  return {
    kind: "event",
    spec: {
      pluginId: draft.pluginId,
      pluginName: draft.pluginName,
      eventType: draft.eventType,
      eventName: draft.eventName,
      pollIntervalSeconds: draft.pollIntervalSeconds ?? undefined,
      filters,
    },
  };
}
