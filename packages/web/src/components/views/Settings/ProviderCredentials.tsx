import { Cell, If } from "retend";
import { Field, Icon, Input } from "squire-ui";

import { useLiveValue } from "@/utils/fieldValue";
import { useSecretVisibility } from "@/utils/secretField";

import type { ProviderFieldState } from "./ProviderFields";

import classes from "./Providers.module.css";

interface ProviderCredentialsProps {
  fields: ProviderFieldState;
  existing: boolean;
}

export function ProviderCredentials(props: ProviderCredentialsProps) {
  const { fields, existing } = props;
  const { secret, header } = fields;
  const showAdvanced = Cell.source(false);
  const visibility = useSecretVisibility();
  // Update the live input value after saving clears the secret cell.
  const secretRef = useLiveValue(secret);
  const placeholder = existing ? "Saved. Enter a new key to replace it" : "Paste your API key";
  const hint = existing
    ? "Leave blank to keep the saved key."
    : "Optional for local servers and services without keys.";
  const headerHint = existing
    ? "For services that route requests by conversation. Leave blank to keep the current setting."
    : "For services that route requests by conversation.";
  const setHeader = (next: string) => header.set(next);

  return (
    <>
      <Field id="provider-api-key" class={classes.field}>
        <Field.Label class={classes.fieldLabel}>API key</Field.Label>
        <span class={classes.inputFrame}>
          <input
            ref={secretRef}
            id="provider-api-key-control"
            type={visibility.inputType}
            value={secret}
            aria-describedby="provider-api-key-description"
            {...{ autocomplete: "new-password" }}
            placeholder={placeholder}
            onInput={(event) => {
              secret.set((event.currentTarget as HTMLInputElement).value);
            }}
          />
          <button
            type="button"
            title={visibility.label}
            aria-label={visibility.label}
            class={classes.inputButton}
            onClick={visibility.toggle}
          >
            <Icon name={visibility.icon} aria-hidden="true" />
          </button>
        </span>
        <Field.Description class={classes.fieldHint}>{hint}</Field.Description>
      </Field>
      <button
        type="button"
        aria-expanded={showAdvanced}
        class={classes.disclosure}
        onClick={() => {
          showAdvanced.set(!showAdvanced.get());
        }}
      >
        <Icon name="caret" aria-hidden="true" />
        Advanced
      </button>
      {If(showAdvanced, () => {
        return (
          <Field id="provider-session-header" class={classes.field}>
            <Field.Label class={classes.fieldLabel}>Session header</Field.Label>
            <Input
              type="text"
              value={header}
              placeholder="e.g. x-opencode-session"
              class={classes.input}
              onChange={setHeader}
            />
            <Field.Description class={classes.fieldHint}>{headerHint}</Field.Description>
          </Field>
        );
      })}
    </>
  );
}
