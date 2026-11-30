import { Cell, For } from "retend";
import { Icon } from "squire-ui";

import { THEME_SWATCHES, type ThemeSwatch } from "./PluginModalDrafts";
import { PluginModalMcpReviewIcon } from "./PluginModalMcpReviewIcon";

import classes from "./Plugins.module.css";

interface PluginModalMcpReviewSwatchProps {
  swatch: ThemeSwatch;
  themeColor: Cell<string>;
  onSelect: (color: string) => void;
}

function PluginModalMcpReviewSwatch(props: PluginModalMcpReviewSwatchProps) {
  const { swatch, themeColor, onSelect } = props;
  const checked = Cell.derived(() => themeColor.get() === swatch.value);

  return (
    <label
      title={swatch.label}
      class={classes.mcpReviewSwatch}
      style={{ "--swatch-color": swatch.value }}
    >
      <input
        type="radio"
        name="mcp-plugin-theme-swatch"
        value={swatch.value}
        checked={checked}
        aria-label={swatch.label}
        onChange={() => onSelect(swatch.value)}
      />
      <Icon name="checkmark" aria-hidden="true" />
    </label>
  );
}

interface PluginModalMcpReviewAppearanceProps {
  themeColor: Cell<string>;
  /** Icon source saved with the plugin: a URL or data URI. */
  iconSrc: Cell<string>;
  iconFailed: Cell<boolean>;
  appearanceOpen: Cell<boolean>;
  onThemeColorChange: (color: string) => void;
  onIconSrcChange: (src: string) => void;
  onIconFailedChange: (failed: boolean) => void;
}

export function PluginModalMcpReviewAppearance(props: PluginModalMcpReviewAppearanceProps) {
  const {
    themeColor,
    iconSrc,
    iconFailed,
    appearanceOpen,
    onThemeColorChange,
    onIconSrcChange,
    onIconFailedChange,
  } = props;
  const appearanceHidden = Cell.derived(() => !appearanceOpen.get());
  const customColor = Cell.derived(() => {
    const current = themeColor.get();
    return !THEME_SWATCHES.some((swatch) => swatch.value === current);
  });
  const handleCustomColorInput = (event: Event) => {
    onThemeColorChange((event.currentTarget as HTMLInputElement).value);
  };

  return (
    <div id="mcp-review-appearance" hidden={appearanceHidden} class={classes.mcpReviewAppearance}>
      <fieldset class={classes.mcpReviewSwatches}>
        <legend>Color</legend>
        <div class={classes.mcpReviewSwatchList}>
          {For(THEME_SWATCHES, (swatch) => (
            <PluginModalMcpReviewSwatch
              swatch={swatch}
              themeColor={themeColor}
              onSelect={onThemeColorChange}
            />
          ))}
          <label
            data-custom
            data-active={customColor}
            title="Custom color"
            class={classes.mcpReviewSwatch}
          >
            <input
              type="color"
              value={themeColor}
              aria-label="Custom color"
              onInput={handleCustomColorInput}
            />
            <Icon name="edit" aria-hidden="true" />
          </label>
        </div>
      </fieldset>
      <PluginModalMcpReviewIcon
        iconSrc={iconSrc}
        iconFailed={iconFailed}
        onIconSrcChange={onIconSrcChange}
        onIconFailedChange={onIconFailedChange}
      />
    </div>
  );
}
