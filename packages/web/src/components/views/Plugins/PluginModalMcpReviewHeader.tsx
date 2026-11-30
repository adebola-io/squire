import { If } from "retend";
import type { Cell } from "retend";
import { Icon } from "squire-ui";

import type { DesktopMcpCandidate } from "@/platform/desktopClient";

import classes from "./Plugins.module.css";

interface PluginModalMcpReviewHeaderProps {
  candidate: DesktopMcpCandidate;
  name: Cell<string>;
  version: Cell<string>;
  iconSrc: Cell<string>;
  showIcon: Cell<boolean>;
  appearanceOpen: Cell<boolean>;
  onNameChange: (next: string) => void;
  onVersionChange: (next: string) => void;
  onToggleAppearance: () => void;
  onIconError: () => void;
}

export function PluginModalMcpReviewHeader(props: PluginModalMcpReviewHeaderProps) {
  const {
    candidate,
    name,
    version,
    iconSrc,
    showIcon,
    appearanceOpen,
    onNameChange,
    onVersionChange,
    onToggleAppearance,
    onIconError,
  } = props;
  const handleNameInput = (event: Event) => {
    onNameChange((event.currentTarget as HTMLInputElement).value);
  };
  const handleVersionInput = (event: Event) => {
    onVersionChange((event.currentTarget as HTMLInputElement).value);
  };

  return (
    <header class={classes.mcpReviewHeader}>
      <button
        type="button"
        title="Change icon and color"
        aria-label="Change icon and color"
        aria-expanded={appearanceOpen}
        aria-controls="mcp-review-appearance"
        class={classes.mcpReviewIcon}
        onClick={onToggleAppearance}
      >
        {If(showIcon, {
          true: () => <img src={iconSrc} alt="" onError={onIconError} />,
          false: () => <Icon name="plugin" aria-hidden="true" />,
        })}
        <span aria-hidden="true" class={classes.mcpReviewIconBadge}>
          <Icon name="edit" aria-hidden="true" />
        </span>
      </button>
      <div class={classes.mcpReviewTitle}>
        <label data-kind="name" title="Edit name" class={classes.mcpReviewEditable}>
          <input
            type="text"
            value={name}
            placeholder="Plugin name"
            aria-label="Name"
            required
            onInput={handleNameInput}
          />
          <Icon name="edit" aria-hidden="true" />
        </label>
        <p class={classes.mcpReviewSubtitle}>
          <span title={`MCP Plugin connected to ${candidate.connection}`}>MCP Plugin</span>
          <label data-kind="version" title="Edit version" class={classes.mcpReviewEditable}>
            <span aria-hidden="true">v</span>
            <input
              type="text"
              size={6}
              value={version}
              placeholder="version"
              aria-label="Version (optional)"
              onInput={handleVersionInput}
            />
          </label>
        </p>
      </div>
    </header>
  );
}
