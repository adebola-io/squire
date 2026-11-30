import { Cell, For, If } from "retend";
import { Textarea } from "squire-ui";

import type { DesktopPersonalization, PersonalizationPreset } from "@/platform/desktopClient";

import editor from "../SettingsEditor.module.css";
import classes from "./Personalization.module.css";

interface PresetOption {
  id: PersonalizationPreset;
  label: string;
  description: string;
}

const PRESETS: readonly PresetOption[] = [
  { id: "default", label: "Default", description: "Squire's standard response style." },
  { id: "warm", label: "Warm", description: "Considerate and thoughtful without losing clarity." },
  { id: "friendly", label: "Friendly", description: "Natural, approachable and conversational." },
  {
    id: "concise",
    label: "Concise & professional",
    description: "Direct, focused responses with a neutral tone.",
  },
];

// Keep in sync with server/src/personalization/mod.rs::MAX_INSTRUCTIONS.
const MAX_INSTRUCTIONS = 11_000;
export const instructionsError = (text: string) =>
  Array.from(text).length > MAX_INSTRUCTIONS
    ? `Custom instructions cannot exceed ${MAX_INSTRUCTIONS.toLocaleString()} characters.`
    : null;

interface InstructionFieldProps {
  draft: Cell<DesktopPersonalization>;
  busy: Cell<boolean>;
  error: Cell<string | null>;
  change: (patch: Partial<DesktopPersonalization>) => void;
  validate: () => boolean;
}

export function InstructionField(props: InstructionFieldProps) {
  const { draft, busy, error, change, validate } = props;
  const value = Cell.derived(() => draft.get().instructions);
  const invalid = Cell.derived(() => error.get() !== null);
  return (
    <section aria-labelledby="personalization-instructions-title" class={editor.group}>
      <h2 id="personalization-instructions-title" class={editor.groupHeading}>
        Custom instructions
      </h2>
      <p id="personalization-instructions-hint" class={classes.hint}>
        What should Squire always know or keep in mind when responding?
      </p>
      <Textarea
        name="instructions"
        aria-labelledby="personalization-instructions-title"
        aria-describedby="personalization-instructions-hint personalization-instructions-error"
        aria-invalid={invalid}
        value={value}
        disabled={busy}
        class={classes.textarea}
        onInput={(event: Event) =>
          change({ instructions: (event.currentTarget as HTMLTextAreaElement).value })
        }
        onBlur={validate}
      />
      {If(error, (reason) => (
        <p id="personalization-instructions-error" role="alert" class={editor.fieldError}>
          {reason}
        </p>
      ))}
    </section>
  );
}

interface PresetOptionsProps {
  draft: Cell<DesktopPersonalization>;
  busy: Cell<boolean>;
  change: (patch: Partial<DesktopPersonalization>) => void;
}

export function PresetOptions(props: PresetOptionsProps) {
  const { draft, busy, change } = props;
  const options = PRESETS.map((option) => ({
    ...option,
    checked: Cell.derived(() => draft.get().preset === option.id),
  }));
  return (
    <fieldset disabled={busy} class={classes.presets}>
      <legend class={editor.groupHeading}>Response style</legend>
      <div class={classes.options}>
        {For(
          options,
          (option) => (
            <label class={classes.option}>
              <input
                type="radio"
                name="preset"
                value={option.id}
                checked={option.checked}
                class={classes.radio}
                onChange={() => change({ preset: option.id })}
              />
              <span class={classes.optionText}>
                <span class={classes.optionName}>{option.label}</span>
                <span class={classes.hint}>{option.description}</span>
              </span>
            </label>
          ),
          { key: "id" },
        )}
      </div>
    </fieldset>
  );
}
