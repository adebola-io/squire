import { For, If } from "retend";
import type { Cell } from "retend";
import { Button, Field, Input, Loader } from "squire-ui";

import type { DesktopMarketplaceEntry, DesktopMcpAuthorization } from "@/platform/desktopClient";
import { openExternalUrl } from "@/platform/host";
import { secretInputAttributes } from "@/utils/secretField";

import type { SecretDraftStore } from "./PluginModalDrafts";

import classes from "./Plugins.module.css";

interface SetupProps {
  entry: DesktopMarketplaceEntry;
  executablePath: Cell<string>;
  onExecutablePathChange: (value: string) => void;
  secrets: SecretDraftStore;
}

export function MarketplaceMcpSetup(props: SetupProps) {
  const { entry, executablePath, onExecutablePathChange, secrets } = props;
  return (
    <div class={classes.marketplaceMcpFields}>
      {If(entry.manifest.mcpTransport === "stdio", () => (
        <Field id={`marketplace-mcp-executable-${entry.manifest.id}`}>
          <Field.Label>Executable path (optional)</Field.Label>
          <Input
            type="text"
            value={executablePath}
            placeholder="Use command from PATH"
            onChange={onExecutablePathChange}
          />
          <Field.Description>
            Only needed if Squire cannot find the executable. Use the full path to the installed
            app's CLI or uvx.
          </Field.Description>
        </Field>
      ))}
      {For(
        entry.manifest.secrets,
        (secret) => {
          const value = secrets.cellFor(entry.manifest.id, secret.name);
          const fieldId = `marketplace-mcp-secret-${entry.manifest.id}-${secret.name.toLowerCase().replace(/[^a-z0-9]+/g, "-")}`;
          return (
            <Field id={fieldId}>
              <Field.Label>{secret.name}</Field.Label>
              <Input
                {...secretInputAttributes()}
                value={value}
                placeholder={secret.description}
                onChange={(next) => value.set(next)}
              />
            </Field>
          );
        },
        { key: "name" },
      )}
    </div>
  );
}

interface AuthorizeProps {
  authorization: Cell<DesktopMcpAuthorization | null>;
}

export function MarketplaceMcpAuthorize(props: AuthorizeProps) {
  const { authorization } = props;
  return (
    <div aria-busy="true" class={classes.mcpAuthorizePanel}>
      <Loader size="small" label="Waiting for authorization" class={classes.marketplaceMcpLoader} />
      <p>Waiting for authorization…</p>
      {If(authorization, (current) => (
        <Button
          variant="outline"
          type="button"
          onClick={() => openExternalUrl(current.authorizationUrl)}
        >
          Open sign-in page
        </Button>
      ))}
    </div>
  );
}
