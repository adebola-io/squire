import { If } from "retend";
import type { Cell } from "retend";
import { Field, Input, Toggle } from "squire-ui";

import { bindValue } from "@/utils/fieldValue";
import { secretInputAttributes } from "@/utils/secretField";

import type { McpConnectDraft } from "./PluginModalDrafts";
import { AdvancedToggle } from "./PluginModalMcpAdvancedToggle";
import { PairTextarea, usePairField } from "./PluginModalMcpPairField";

import classes from "./Plugins.module.css";

interface OAuthFieldsProps {
  draft: McpConnectDraft;
}

function OAuthFields(props: OAuthFieldsProps) {
  const { draft } = props;

  return (
    <>
      <Field id="mcp-oauth-client-id">
        <Field.Label>OAuth client ID (optional)</Field.Label>
        <Input
          type="text"
          value={draft.oauthClientId}
          autoComplete="off"
          onInput={bindValue(draft.oauthClientId)}
        />
      </Field>
      <Field id="mcp-oauth-client-secret">
        <Field.Label>OAuth client secret (optional)</Field.Label>
        <Input
          {...secretInputAttributes()}
          value={draft.oauthClientSecret}
          onInput={bindValue(draft.oauthClientSecret)}
        />
      </Field>
      <Field id="mcp-oauth-scopes">
        <Field.Label>OAuth scopes (space-separated, optional)</Field.Label>
        <Input
          type="text"
          value={draft.oauthScopes}
          autoComplete="off"
          onInput={bindValue(draft.oauthScopes)}
        />
      </Field>
    </>
  );
}

interface HttpFieldsProps {
  draft: McpConnectDraft;
  showAdvanced: Cell<boolean>;
  advancedLabel: Cell<string>;
  onToggle: () => void;
}

export function HttpFields(props: HttpFieldsProps) {
  const { draft, showAdvanced, advancedLabel, onToggle } = props;
  const { authorize } = draft;
  const headers = usePairField("mcp-headers", draft.headers);
  const secretHeaders = usePairField("mcp-secret-headers", draft.secretHeaders);
  const toggleAuthorization = () => authorize.set(!authorize.get());
  const onUrlInput = (event: Event) => {
    const target = event.currentTarget as HTMLInputElement;
    draft.url.set(target.value);
    try {
      const url = new URL(target.value);
      if (
        url.protocol === "https:" &&
        url.hostname.endsWith(".googleapis.com") &&
        url.pathname.startsWith("/mcp")
      ) {
        authorize.set(true);
      }
    } catch {
      // Ignore incomplete URLs while the user types.
    }
  };

  return (
    <>
      <Field id="mcp-url">
        <Field.Label>Server URL</Field.Label>
        <Input
          type="url"
          value={draft.url}
          placeholder="https://example.com/mcp"
          required
          onInput={onUrlInput}
        />
      </Field>
      <div class={classes.mcpSignInRow}>
        <span>Sign in before adding</span>
        <Toggle
          on={authorize}
          title="Sign in before adding"
          aria-label="Sign in before adding"
          class={classes.detailToggle}
          onChange={toggleAuthorization}
        />
      </div>
      {If(authorize, () => (
        <OAuthFields draft={draft} />
      ))}
      <AdvancedToggle showAdvanced={showAdvanced} label={advancedLabel} onToggle={onToggle} />
      {If(showAdvanced, () => (
        <>
          <PairTextarea
            field={headers}
            label="Headers"
            placeholder={"X-Client=desktop\nX-Region=us"}
          />
          <PairTextarea
            field={secretHeaders}
            label="Secret headers"
            placeholder="Authorization=Bearer token"
          />
        </>
      ))}
    </>
  );
}
