import type { DesktopSettingsValues } from "@/platform/desktopClient";

export type SettingKey =
  | `ports.${keyof DesktopSettingsValues["ports"]}`
  | `limits.${keyof DesktopSettingsValues["limits"]}`;

export interface SettingField {
  key: SettingKey;
  label: string;
  hint: string;
  min?: number;
  max?: number;
  /** Converts the user-facing unit to the persisted integer unit. */
  scale?: number;
  unit?: string;
}

export interface SettingGroup {
  heading: string;
  fields: readonly SettingField[];
}

export interface SettingsPageDefinition {
  title: string;
  subtitle?: string;
  groups: readonly SettingGroup[];
}

export const PAGES = {
  privacy: {
    title: "Security & data",
    groups: [
      {
        heading: "Connection history",
        fields: [
          {
            key: "limits.connectionPayloadRetentionDays",
            label: "Payload retention",
            hint: "Remove old connection payloads after this many days.",
            min: 1,
            unit: "days",
          },
        ],
      },
    ],
  },
  advanced: {
    title: "Advanced",
    subtitle: "How Squire runs commands and connects with other applications.",
    groups: [
      {
        heading: "Network",
        fields: [
          {
            key: "ports.web",
            label: "Local web port",
            hint: "The loopback port for the passwordless Squire interface.",
            min: 1,
            max: 65535,
          },
        ],
      },
      {
        heading: "Execution",
        fields: [
          {
            key: "limits.commandTimeoutMs",
            label: "Command timeout",
            hint: "Time allowed for a command to complete.",
            scale: 1000,
            unit: "seconds",
          },
          {
            key: "limits.actionMaxRuntimeMs",
            label: "Plugin action timeout",
            hint: "Maximum runtime of an individual plugin action.",
            scale: 60000,
            unit: "minutes",
          },
          {
            key: "limits.commandOutputLimitBytes",
            label: "Command output limit",
            hint: "Maximum output captured from a command.",
            scale: 1000,
            unit: "kB",
          },
        ],
      },
      {
        heading: "Files & search",
        fields: [
          {
            key: "limits.maxFileSizeBytes",
            label: "Maximum file size",
            hint: "Largest file a tool can process.",
            scale: 1000,
            unit: "kB",
          },
          {
            key: "limits.maxReadFileSizeBytes",
            label: "Read size limit",
            hint: "Maximum file content a tool can read.",
            scale: 1000,
            unit: "kB",
          },
          {
            key: "limits.maxSearchLineLength",
            label: "Search line length",
            hint: "Maximum characters shown per matching line.",
            min: 1,
            unit: "chars",
          },
          {
            key: "limits.treeMaxResults",
            label: "Directory results",
            hint: "Maximum entries returned by a directory tree query.",
            min: 1,
            unit: "entries",
          },
        ],
      },
    ],
  },
} as const satisfies Record<string, SettingsPageDefinition>;

export type SettingsKind = keyof typeof PAGES;
export type DraftValues = Record<SettingKey, string>;

export const fieldsOf = (definition: SettingsPageDefinition): SettingField[] =>
  definition.groups.flatMap((group) => [...group.fields]);

export const displayValue = (field: SettingField, value: number): string =>
  String(field.scale !== undefined ? value / field.scale : value);

/** Read nested settings through field paths without a separate flattened schema. */
export function settingValue(settings: DesktopSettingsValues, key: SettingKey): number {
  const [section, field] = key.split(".") as [keyof DesktopSettingsValues, string];
  return (settings[section] as unknown as Record<string, number>)[field];
}

export function makeDraft(
  settings: DesktopSettingsValues,
  definition: SettingsPageDefinition,
): DraftValues {
  const values = {} as DraftValues;
  for (const field of fieldsOf(definition)) {
    values[field.key] = displayValue(field, settingValue(settings, field.key));
  }
  return values;
}

/**
 * Native constraints validate input ranges and required values. Check integer storage precision
 * after unit conversion.
 */
export function fieldError(field: SettingField, value: string): string | null {
  const stored = Number(value) * (field.scale ?? 1);
  if (!Number.isSafeInteger(stored)) return "Enter a number with a supported precision.";
  if (stored < 1) return "Enter a value greater than zero.";
  return null;
}

interface DraftChangesResult {
  changes: Partial<DesktopSettingsValues>;
  errors: Record<string, string>;
}

export function draftChanges(
  definition: SettingsPageDefinition,
  saved: DesktopSettingsValues,
  draft: DraftValues,
): DraftChangesResult {
  const changes: Partial<DesktopSettingsValues> = {};
  const errors: Record<string, string> = {};
  const baseline = makeDraft(saved, definition);
  for (const field of fieldsOf(definition)) {
    const current = draft[field.key];
    const problem = fieldError(field, current);
    if (problem !== null) {
      errors[field.key] = problem;
      continue;
    }
    if (current === baseline[field.key]) continue;
    const value = Math.round(Number(current) * (field.scale ?? 1));
    const [section, property] = field.key.split(".");
    const sectionChanges = (changes as Record<string, Record<string, unknown>>)[section] ?? {};
    sectionChanges[property] = value;
    (changes as Record<string, Record<string, unknown>>)[section] = sectionChanges;
  }
  return { changes, errors };
}
