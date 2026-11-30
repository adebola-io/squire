import { Cell } from "retend";
import { Icon } from "squire-ui";

import type { DesktopMcpCandidate } from "@/platform/desktopClient";
import { bindValue } from "@/utils/fieldValue";

import type { McpReviewDraft } from "./PluginModalDrafts";
import { PluginModalMcpReviewActions } from "./PluginModalMcpReviewActions";
import { PluginModalMcpReviewAppearance } from "./PluginModalMcpReviewAppearance";
import { PluginModalMcpReviewHeader } from "./PluginModalMcpReviewHeader";

import classes from "./Plugins.module.css";

interface PluginModalMcpReviewStepProps {
  candidate: DesktopMcpCandidate;
  draft: McpReviewDraft;
}

export function PluginModalMcpReviewStep(props: PluginModalMcpReviewStepProps) {
  const { candidate, draft } = props;
  const { themeColor, iconSrc } = draft;
  const iconFailed = Cell.source(false);
  const appearanceOpen = Cell.source(false);

  const showIcon = Cell.derived(() => iconSrc.get() !== "" && !iconFailed.get());

  const toggleAppearance = () => {
    appearanceOpen.set(!appearanceOpen.get());
  };

  return (
    <div class={classes.mcpReview} style={{ "--plugin-theme-color": themeColor }}>
      <PluginModalMcpReviewHeader
        candidate={candidate}
        name={draft.name}
        version={draft.version}
        iconSrc={iconSrc}
        showIcon={showIcon}
        appearanceOpen={appearanceOpen}
        onNameChange={(next) => draft.name.set(next)}
        onVersionChange={(next) => draft.version.set(next)}
        onToggleAppearance={toggleAppearance}
        onIconError={() => iconFailed.set(true)}
      />

      <PluginModalMcpReviewAppearance
        themeColor={themeColor}
        iconSrc={iconSrc}
        iconFailed={iconFailed}
        appearanceOpen={appearanceOpen}
        onThemeColorChange={(next) => themeColor.set(next)}
        onIconSrcChange={(next) => iconSrc.set(next)}
        onIconFailedChange={(next) => iconFailed.set(next)}
      />

      <label data-kind="description" title="Edit description" class={classes.mcpReviewEditable}>
        {/* Set initial text through children; native <textarea> has no value prop in retend-web. */}
        <textarea
          rows={2}
          placeholder="What this Plugin does"
          aria-label="Description"
          required
          onInput={bindValue(draft.description)}
        >
          {draft.description.peek()}
        </textarea>
        <Icon name="edit" aria-hidden="true" />
      </label>

      <PluginModalMcpReviewActions actions={candidate.actions} connection={candidate.connection} />
    </div>
  );
}
