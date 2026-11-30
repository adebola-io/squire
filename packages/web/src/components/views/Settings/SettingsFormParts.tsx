import { For, If, type Cell } from "retend";
import { Button } from "squire-ui";

import type { DraftValues, SettingsPageDefinition } from "./SettingsDefinitions";
import { FieldInput } from "./SettingsField";

import classes from "./SettingsEditor.module.css";

interface SettingsGroupsProps {
  definition: SettingsPageDefinition;
  draft: Cell<DraftValues>;
  errors: Cell<Record<string, string>>;
  busy: Cell<boolean>;
  onDraftChange: (next: DraftValues) => void;
  onErrorsChange: (next: Record<string, string>) => void;
}

export function SettingsGroups(props: SettingsGroupsProps) {
  const { definition, draft, errors, busy, onDraftChange, onErrorsChange } = props;
  return (
    <>
      {For(
        [...definition.groups],
        (group) => (
          <section aria-label={group.heading} class={classes.group}>
            <h2 title={group.heading} class={classes.groupHeading}>
              {group.heading}
            </h2>
            <div class={classes.groupFields}>
              {For(
                [...group.fields],
                (field) => (
                  <FieldInput
                    field={field}
                    draft={draft}
                    errors={errors}
                    busy={busy}
                    onDraftChange={onDraftChange}
                    onErrorsChange={onErrorsChange}
                  />
                ),
                { key: "key" },
              )}
            </div>
          </section>
        ),
        { key: "heading" },
      )}
    </>
  );
}

interface SettingsFooterProps {
  error: Cell<string | null>;
  showFooter: Cell<boolean>;
  showSuccess: Cell<boolean>;
  showSave: Cell<boolean>;
  disabled: Cell<boolean>;
  buttonLabel: Cell<string>;
}

export function SettingsFooter(props: SettingsFooterProps) {
  const { error, showFooter, showSuccess, showSave, disabled, buttonLabel } = props;
  return (
    <>
      {If(showFooter, () => (
        <div class={classes.footer}>
          <div class={classes.feedback}>
            {If(error, (message) => (
              <p role="alert" title={message} class={classes.error}>
                {message}
              </p>
            ))}
            {If(showSuccess, () => (
              <p role="status" class={classes.success}>
                Changes saved.
              </p>
            ))}
          </div>
          {If(showSave, () => (
            <Button type="submit" disabled={disabled} class={classes.saveButton}>
              {buttonLabel}
            </Button>
          ))}
        </div>
      ))}
    </>
  );
}
