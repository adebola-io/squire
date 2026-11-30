/** Accent tone names shared across answer components, sanitizer, and charts. */
export const ACCENT_TONES = [
  "blue",
  "green",
  "teal",
  "violet",
  "amber",
  "orange",
  "rose",
  "cyan",
  "indigo",
  "lime",
  "pink",
] as const;

/** Shared rich-reply accent palette for sanitization and charts. */
export const RICH_TONES = ACCENT_TONES.map((tone) => `ui-${tone}`);

/** Cycle categorical colors after all eleven are used. */
export const CHART_COLORS = [
  "blue",
  "orange",
  "teal",
  "violet",
  "lime",
  "rose",
  "cyan",
  "amber",
  "indigo",
  "green",
  "pink",
].map((tone) => `var(--ui-${tone})`);
