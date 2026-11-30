import { Cell, If } from "retend";
import { Field, Input } from "squire-ui";

import { AppLink } from "@/components/ui/AppLink";

import { providerPath } from "./settingsDevice";
import { useSettings } from "./SettingsScope";

import classes from "./Providers.module.css";

interface CheckedFieldProps {
  id: string;
  label: string;
  value: Cell<string>;
  error: Cell<string | null>;
  onValueChange: (value: string) => void;
  onCheck: () => boolean;
  placeholder: string;
  type?: "text" | "url";
}

/** Required text input with validation on blur. */
export function CheckedField(props: CheckedFieldProps) {
  const { id, label, value, error, onValueChange, onCheck, placeholder, type = "text" } = props;
  const invalid = Cell.derived(() => {
    return error.get() !== null;
  });
  const check = () => {
    onCheck();
  };

  return (
    <Field id={id} invalid={invalid} class={classes.field}>
      <Field.Label class={classes.fieldLabel}>{label}</Field.Label>
      <Input
        type={type}
        value={value}
        required
        placeholder={placeholder}
        class={classes.input}
        onChange={onValueChange}
        onBlur={check}
      />
      <Field.ErrorMessage class={classes.fieldError}>{error}</Field.ErrorMessage>
    </Field>
  );
}

interface BuiltinHintProps {
  kind: Cell<string>;
}

/**
 * Link to the matching built-in provider while allowing a separate account or endpoint to be
 * added.
 */
export function BuiltinHint(props: BuiltinHintProps) {
  const { kind } = props;
  const { device, providers } = useSettings();
  const match = Cell.derivedAsync(async (get) => {
    const chosen = get(kind);
    const target = get(device);
    const found = (await get(providers)).profiles.find((profile) => {
      return profile.builtin && profile.kind === chosen;
    });
    // The link names the chosen computer, and opens that provider's connection tab.
    return found === undefined
      ? null
      : { profile: found, href: providerPath(found.id, target, "connection") };
  });

  return If(match, ({ profile, href }) => {
    return (
      <p class={classes.fieldHint}>
        {profile.displayName} is already in your providers.{" "}
        <AppLink href={href} class={classes.inlineLink}>
          Add your key there
        </AppLink>
        , or continue to add a second {profile.displayName} connection.
      </p>
    );
  });
}
