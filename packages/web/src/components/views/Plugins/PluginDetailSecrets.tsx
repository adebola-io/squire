import { Cell, For, If } from "retend";
import type { AsyncCell } from "retend";
import { FadeScroll, Field, Icon } from "squire-ui";

import { ErrorToast } from "@/components/ui/ErrorToast";
import { setPluginSecret } from "@/platform/desktopClient";
import type {
  DesktopPlugin,
  DesktopPluginSecretState,
  DesktopPluginSecretsResponse,
} from "@/platform/desktopClient";
import { usePluginState } from "@/scopes/PluginScope";
import { useSecretVisibility } from "@/utils/secretField";

import { PluginDetailPanelHeader } from "./PluginDetailPanelHeader";

import classes from "./Plugins.module.css";

interface PluginSecretListProps {
  plugin: AsyncCell<DesktopPlugin | null>;
  secretsResponse: AsyncCell<DesktopPluginSecretsResponse>;
  onSecretsRevalidate: () => void;
}

export function PluginSecretList(props: PluginSecretListProps) {
  const { plugin, secretsResponse, onSecretsRevalidate } = props;
  const search = Cell.source("");
  const pluginId = Cell.derivedAsync(async (get) => (await get(plugin))?.id ?? "");
  const secrets = Cell.derivedAsync(async (get) => {
    const query = get(search).trim().toLowerCase();
    const secretList = (await get(secretsResponse)).secrets;
    if (query === "") return secretList;
    return secretList.filter((secret) =>
      [secret.name, secret.description].join(" ").toLowerCase().includes(query),
    );
  });

  return (
    <div class={classes.detailPanel}>
      <PluginDetailPanelHeader
        search={search}
        placeholder="Search secrets"
        onSearchChange={(next) => search.set(next)}
      />
      <FadeScroll>
        <ul aria-busy={secretsResponse.pending} class={classes.detailList}>
          {For(
            secrets,
            (secret) => (
              <PluginSecretRow
                pluginId={pluginId}
                secret={secret}
                onSecretsRevalidate={onSecretsRevalidate}
              />
            ),
            { key: "name" },
          )}
        </ul>
      </FadeScroll>
    </div>
  );
}

interface PluginSecretRowProps {
  pluginId: AsyncCell<string>;
  secret: DesktopPluginSecretState;
  onSecretsRevalidate: () => void;
}

function PluginSecretRow(props: PluginSecretRowProps) {
  const { pluginId, secret, onSecretsRevalidate } = props;
  const draft = Cell.source("");
  const visibility = useSecretVisibility("typed secret");
  // The secret is written to the computer the page acts on.
  const { selectedDevice } = usePluginState();
  const saveSecret = Cell.task(async (value: string) => {
    await setPluginSecret(selectedDevice.get(), await pluginId.get(), secret.name, value);
    draft.set("");
    visibility.hide();
    // Refresh secrets independently because the plugin index does not contain them.
    onSecretsRevalidate();
  });
  const saveDisabled = Cell.derived(() => draft.get() === "" || saveSecret.pending.get());
  const saveLabel = Cell.derived(() => (saveSecret.pending.get() ? "Saving…" : "Save"));
  const error = Cell.derived(() => saveSecret.error.get()?.message ?? null);
  const inputName = Cell.derivedAsync(async (get) => `${await get(pluginId)}.${secret.name}`);
  const fieldId = `plugin-secret-${secret.name.toLowerCase().replace(/[^a-z0-9]+/g, "-")}`;
  const placeholder = secret.configured ? "************************" : "Not set";

  const onSubmit = (event: SubmitEvent | undefined) => {
    if (!event || saveDisabled.get()) return;
    saveSecret.runWith(draft.get());
  };
  const onInput = (event: Event) => {
    if (event) {
      draft.set((event.currentTarget as HTMLInputElement).value);
    }
  };

  return (
    <li data-kind="secret" aria-busy={saveSecret.pending}>
      <ErrorToast error={error} />
      <Field id={fieldId} class={classes.detailRow}>
        <div class={classes.detailRowText}>
          <Field.Label class={classes.detailRowTitle}>
            <span title={secret.name}>{secret.name}</span>
          </Field.Label>
          <Field.Description title={secret.description} class={classes.pluginSecretDescription}>
            {secret.description}
          </Field.Description>
        </div>
        <form class={classes.detailSecretInputFrame} onSubmit--prevent={onSubmit}>
          <input
            id={`${fieldId}-control`}
            name={inputName}
            type={visibility.inputType}
            placeholder={placeholder}
            value={draft}
            disabled={saveSecret.pending}
            aria-describedby={`${fieldId}-description`}
            class={classes.pluginSecretInput}
            onInput={onInput}
          />
          <button
            type="button"
            title={visibility.label}
            disabled={saveSecret.pending}
            class={classes.detailSecretToggle}
            onClick={visibility.toggle}
          >
            <Icon name="eye" aria-hidden="true" />
          </button>
          <button type="submit" disabled={saveDisabled} class={classes.detailSecretSave}>
            {If(saveSecret.pending, {
              true: () => (
                <Icon name="loading" aria-hidden="true" class={classes.detailLoadingIcon} />
              ),
              false: () => saveLabel,
            })}
          </button>
        </form>
      </Field>
    </li>
  );
}
