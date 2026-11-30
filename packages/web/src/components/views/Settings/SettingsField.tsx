import { Cell, If } from "retend";
import { Input } from "squire-ui";

import { SettingRow } from "./SettingRow";
import { fieldError, type DraftValues, type SettingField } from "./SettingsDefinitions";

import classes from "./SettingsEditor.module.css";

interface SettingsFieldProps {
  field: SettingField;
  draft: Cell<DraftValues>;
  errors: Cell<Record<string, string>>;
  busy: Cell<boolean>;
  onDraftChange: (next: DraftValues) => void;
  onErrorsChange: (next: Record<string, string>) => void;
}

export function FieldInput(props: SettingsFieldProps) {
  const { field, draft, errors, busy, onDraftChange, onErrorsChange } = props;
  const id = `settings-${field.key.replaceAll(".", "-")}`;
  // The draft keeps what was typed; an empty one shows as an empty field, not 0.
  const value = Cell.derived(() => {
    const raw = draft.get()[field.key];
    return raw === "" ? Number.NaN : Number(raw);
  });
  const validation = Cell.derived(() => errors.get()[field.key] ?? null);
  const invalid = Cell.derived(() => validation.get() !== null);
  const setError = (reason: string | null) => {
    const current = errors.get();
    if (reason === null && !(field.key in current)) return;
    const updated = { ...current };
    if (reason === null) delete updated[field.key];
    else updated[field.key] = reason;
    onErrorsChange(updated);
  };
  const update = (next: string) => {
    Cell.batch(() => {
      onDraftChange({ ...draft.get(), [field.key]: next });
      setError(null);
    });
  };
  const validate = (event: FocusEvent) => {
    const input = event.currentTarget as HTMLInputElement;
    setError(
      input.validity.valid ? fieldError(field, draft.get()[field.key]) : input.validationMessage,
    );
  };

  const step = field.scale === undefined ? "1" : "any";

  return (
    <SettingRow
      label={field.label}
      labelFor={id}
      hint={
        <p id={`${id}-hint`} title={field.hint}>
          {field.hint}
        </p>
      }
    >
      <div class={classes.inputWrap}>
        <Input
          id={id}
          name={field.key}
          type="number"
          required
          min={field.min}
          max={field.max}
          step={step}
          value={value}
          disabled={busy}
          invalid={invalid}
          ariaDescribedBy={`${id}-hint ${id}-error`}
          class={classes.input}
          onInput={(event: Event) => update((event.currentTarget as HTMLInputElement).value)}
          onBlur={validate}
        >
          {If(field.unit, (unit) => (
            <Input.End>{unit}</Input.End>
          ))}
        </Input>
      </div>
      {If(validation, (message) => (
        <p role="alert" id={`${id}-error`} title={message} class={classes.fieldError}>
          {message}
        </p>
      ))}
    </SettingRow>
  );
}
