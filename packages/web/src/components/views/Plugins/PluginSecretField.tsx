import { Cell } from "retend";
import { Field, Icon } from "squire-ui";

import type { DesktopPluginPreview } from "@/platform/desktopClient";

import classes from "./Plugins.module.css";

interface PluginSecretFieldProps {
  secret: DesktopPluginPreview["secrets"][number];
  value: Cell<string>;
  onValueChange: (value: string) => void;
}

export function PluginSecretField(props: PluginSecretFieldProps) {
  const { secret, value, onValueChange } = props;
  const visible = Cell.source(false);
  const fieldId = `plugin-install-secret-${secret.name.toLowerCase().replace(/[^a-z0-9]+/g, "-")}`;
  const inputType = Cell.derived(() => (visible.get() ? "text" : "password"));
  const toggleTitle = Cell.derived(() => (visible.get() ? "Hide secret" : "Show secret"));
  const toggleIcon = Cell.derived(() => (visible.get() ? "eyeClosed" : "eye"));

  const handleInput = (event: Event) => {
    onValueChange((event.currentTarget as HTMLInputElement).value);
  };

  const toggleVisible = () => {
    visible.set(!visible.get());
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
          type={inputType}
          value={value}
          aria-describedby={`${fieldId}-description`}
          class={classes.pluginSecretInput}
          onInput={handleInput}
        />
        <button
          type="button"
          title={toggleTitle}
          class={classes.pluginSecretToggle}
          onClick={toggleVisible}
        >
          <Icon name={toggleIcon} />
        </button>
      </span>
    </Field>
  );
}
