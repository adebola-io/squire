import { Cell, For, If } from "retend";
import type { AsyncCell } from "retend";
import { FadeScroll, Icon } from "squire-ui";

import type { DesktopPluginPreview, DesktopPluginPreviewIcons } from "@/platform/desktopClient";
import { useColorScheme } from "@/scopes/ColorSchemeScope";
import { pluralize } from "@/utils/misc";

import type { SecretDraftStore } from "./PluginModalDrafts";
import { PluginSecretField } from "./PluginSecretField";

import classes from "./Plugins.module.css";

export interface PluginWithSecrets {
  iconDataUrls?: DesktopPluginPreviewIcons;
  plugin: DesktopPluginPreview;
}

interface PluginSecretSetupProps {
  plugins: AsyncCell<PluginWithSecrets[]>;
  secrets: SecretDraftStore;
}

interface PluginSecretGroupProps extends PluginWithSecrets {
  secrets: SecretDraftStore;
}

function PluginSecretGroup(props: PluginSecretGroupProps) {
  const { iconDataUrls, plugin, secrets } = props;
  const colorScheme = useColorScheme();
  const collapsed = Cell.source(false);
  const iconDataUrl = Cell.derived(() => iconDataUrls?.[colorScheme.get()] ?? null);
  const expanded = Cell.derived(() => !collapsed.get());
  const toggleTitle = Cell.derived(() => (collapsed.get() ? "Show secrets" : "Hide secrets"));

  const toggleCollapsed = () => {
    collapsed.set(!collapsed.get());
  };

  return (
    <li data-collapsed={collapsed} class={classes.pluginSecretGroup}>
      <button
        type="button"
        title={toggleTitle}
        class={classes.pluginSecretHeader}
        onClick={toggleCollapsed}
      >
        <div
          class={classes.pluginPreviewIcon}
          style={{ "--plugin-theme-color": plugin.themeColor }}
        >
          {If(iconDataUrl, (src) => (
            <img src={src} alt="" class={classes.pluginPreviewIconImage} />
          ))}
        </div>
        <span>
          <span title={plugin.name} class={classes.pluginSecretName}>
            {plugin.name}
          </span>
          <span class={classes.pluginSecretCount}>
            {pluralize(plugin.secrets.length, "secret", "secrets")}
          </span>
        </span>
        <Icon name="caret" />
      </button>
      {If(expanded, () => (
        <div class={classes.pluginSecretFields}>
          {For(plugin.secrets, (secret) => {
            const value = secrets.cellFor(plugin.id, secret.name);
            return (
              <PluginSecretField
                secret={secret}
                value={value}
                onValueChange={(next) => value.set(next)}
              />
            );
          })}
        </div>
      ))}
    </li>
  );
}

export function PluginSecretSetup(props: PluginSecretSetupProps) {
  const { plugins, secrets } = props;

  return If(plugins, (plugins) => (
    <FadeScroll class={classes.pluginSecretListScroll}>
      <ul class={classes.pluginSecretList}>
        {For(plugins, ({ iconDataUrls, plugin }) => (
          <PluginSecretGroup iconDataUrls={iconDataUrls} plugin={plugin} secrets={secrets} />
        ))}
      </ul>
    </FadeScroll>
  ));
}
