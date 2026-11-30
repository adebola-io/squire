import type { Cell } from "retend";
import { Icon } from "squire-ui";

import classes from "./Plugins.module.css";

interface AdvancedToggleProps {
  showAdvanced: Cell<boolean>;
  label: Cell<string>;
  onToggle: () => void;
}

export function AdvancedToggle(props: AdvancedToggleProps) {
  const { showAdvanced, label, onToggle } = props;
  return (
    <button
      type="button"
      aria-expanded={showAdvanced}
      class={classes.mcpAdvancedToggle}
      onClick={onToggle}
    >
      <Icon name="caret" aria-hidden="true" />
      <span title={label}>{label}</span>
    </button>
  );
}
