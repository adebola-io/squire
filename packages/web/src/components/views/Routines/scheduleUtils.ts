import type {
  ScheduleSpec,
  TriggerInput,
  TriggerSpec,
  WeekdayCode,
} from "@/platform/desktopEvents";

export type ScheduleFrequency = "once" | ScheduleSpec["frequency"];
export type ScheduleEnding = ScheduleSpec["ending"];
export type { WeekdayCode };

export interface WeekdayOption {
  code: WeekdayCode;
  short: string;
  full: string;
}

export const WEEKDAY_OPTIONS: WeekdayOption[] = [
  { code: "MO", short: "Mon", full: "Monday" },
  { code: "TU", short: "Tue", full: "Tuesday" },
  { code: "WE", short: "Wed", full: "Wednesday" },
  { code: "TH", short: "Thu", full: "Thursday" },
  { code: "FR", short: "Fri", full: "Friday" },
  { code: "SA", short: "Sat", full: "Saturday" },
  { code: "SU", short: "Sun", full: "Sunday" },
];

/** Every editable field of the schedule editor, whichever frequency is shown. */
export interface ScheduleDraft {
  frequency: ScheduleFrequency;
  interval: number;
  /** Day of a one-off run. */
  date: string;
  /** Day that multi-day/week/month intervals count from; kept when a schedule is edited. */
  anchor: string;
  time: string;
  weekdays: WeekdayCode[];
  monthDay: number;
  ending: ScheduleEnding;
  endDate: string;
  endCount: number;
}

function pad2(n: number): string {
  return String(n).padStart(2, "0");
}

/** A calendar day as the `YYYY-MM-DD` a schedule stores. */
export function toDateInputValue(date: Date): string {
  return `${date.getFullYear()}-${pad2(date.getMonth() + 1)}-${pad2(date.getDate())}`;
}

/** The local calendar day of a stored `YYYY-MM-DD`, or `null` when it is not one. */
export function parseDateInputValue(value: string): Date | null {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(value);
  if (!match) return null;
  const date = new Date(Number(match[1]), Number(match[2]) - 1, Number(match[3]));
  return Number.isNaN(date.getTime()) ? null : date;
}

export function defaultScheduleDraft(): ScheduleDraft {
  const now = new Date();
  return {
    frequency: "daily",
    interval: 1,
    date: toDateInputValue(dayFrom(now, 1)),
    anchor: toDateInputValue(now),
    time: "09:00",
    weekdays: [WEEKDAY_OPTIONS[(now.getDay() + 6) % 7].code],
    monthDay: Math.min(28, now.getDate()),
    ending: "never",
    endDate: toDateInputValue(dayFrom(now, 30)),
    endCount: 5,
  };
}

export function scheduleDraftToTriggerInput(draft: ScheduleDraft): TriggerInput {
  if (draft.frequency === "once") {
    return { kind: "at", spec: { date: draft.date, time: draft.time } };
  }
  return {
    kind: "recurring",
    spec: {
      frequency: draft.frequency,
      interval: draft.interval,
      date: draft.anchor,
      time: draft.time,
      weekdays: draft.frequency === "weekly" ? draft.weekdays : undefined,
      monthDay: draft.frequency === "monthly" ? draft.monthDay : undefined,
      ending: draft.ending,
      endDate: draft.ending === "on_date" ? draft.endDate : undefined,
      endCount: draft.ending === "after_count" ? draft.endCount : undefined,
    },
  };
}

/** The editor fields of a saved schedule trigger; fields it does not use keep their defaults. */
export function scheduleDraftOf(trigger: TriggerSpec): ScheduleDraft {
  const draft = defaultScheduleDraft();
  if (trigger.kind === "at") {
    return { ...draft, frequency: "once", date: trigger.spec.date, time: trigger.spec.time };
  }
  if (trigger.kind !== "recurring") return draft;
  const { spec } = trigger;
  return {
    ...draft,
    frequency: spec.frequency,
    interval: spec.interval,
    anchor: spec.date,
    time: spec.time,
    weekdays: spec.weekdays ?? draft.weekdays,
    monthDay: spec.monthDay ?? draft.monthDay,
    ending: spec.ending,
    endDate: spec.endDate ?? draft.endDate,
    endCount: spec.endCount ?? draft.endCount,
  };
}

function dayFrom(date: Date, offset: number): Date {
  return new Date(date.getFullYear(), date.getMonth(), date.getDate() + offset);
}
