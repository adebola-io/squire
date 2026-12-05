import type { Cell } from "retend";
import { Field, Icon } from "squire-ui";

import type { DesktopPluginPreview } from "@/platform/desktopClient";
import { useSecretVisibility } from "@/utils/secretField";

import classes from "./Plugins.module.css";

interface PluginSecretFieldProps {
  secret: DesktopPluginPreview["secrets"][number];
  value: Cell<string>;
  onValueChange: (value: string) => void;
}

export function PluginSecretField(props: PluginSecretFieldProps) {
  const { secret, value, onValueChange } = props;
  const visibility = useSecretVisibility("secret");
  const fieldId = `plugin-install-secret-${secret.name.toLowerCase().replace(/[^a-z0-9]+/g, "-")}`;

  const handleInput = (event: Event) => {
    onValueChange((event.currentTarget as HTMLInputElement).value);
  };

  return (
    <Field id={fieldId} class={classes.pluginSecretField}>
      <span>
        <Field.Label title={secret.name} class={classes.pluginSecretFieldName}>
          {secret.name}
        </Field.Label>
        <Field.Description title={secret.description} class={classes.pluginSecretDescription}>
          {secret.description}
        </Field.Description>
      </span>
      <span class={classes.pluginSecretInputFrame}>
        <input
          id={`${fieldId}-control`}
          {...visibility.attributes}
          value={value}
          aria-describedby={`${fieldId}-description`}
          class={classes.pluginSecretInput}
          onInput={handleInput}
        />
        <button
          type="button"
          title={visibility.label}
          aria-label={visibility.label}
          class={classes.pluginSecretToggle}
          onClick={visibility.toggle}
        >
          <Icon name={visibility.icon} aria-hidden="true" />
        </button>
      </span>
    </Field>
  );
}
