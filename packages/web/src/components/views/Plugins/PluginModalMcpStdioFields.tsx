import { Cell, If } from "retend";
import { Field, Textarea } from "squire-ui";

import { errorMessage } from "@/utils/misc";

import type { McpConnectDraft } from "./PluginModalDrafts";
import { AdvancedToggle } from "./PluginModalMcpAdvancedToggle";
import { parseMcpLaunchCommand } from "./PluginModalMcpCommand";
import { PairTextarea, usePairField } from "./PluginModalMcpPairField";

interface StdioFieldsProps {
  draft: McpConnectDraft;
  showAdvanced: Cell<boolean>;
  advancedLabel: Cell<string>;
  onToggle: () => void;
}

export function StdioFields(props: StdioFieldsProps) {
  const { draft, showAdvanced, advancedLabel, onToggle } = props;
  const env = usePairField("mcp-env", draft.env);
  const secretEnv = usePairField("mcp-secret-env", draft.secretEnv);
  const commandError = Cell.source<string | null>(null);
  const commandInvalid = Cell.derived(() => commandError.get() !== null);
  const validateCommand = (event: Event) => {
    const input = event.currentTarget as HTMLTextAreaElement;
    try {
      parseMcpLaunchCommand(input.value);
      commandError.set(null);
      input.setCustomValidity("");
    } catch (error) {
      const message = errorMessage(error, "Invalid command.");
      commandError.set(message);
      input.setCustomValidity(message);
    }
  };
  const onCommandInput = (event: Event) => {
    const input = event.currentTarget as HTMLTextAreaElement;
    draft.launchCommand.set(input.value);
    input.setCustomValidity("");
    commandError.set(null);
  };

  return (
    <>
      <Field id="mcp-launch-command" invalid={commandInvalid}>
        <Field.Label>Launch command</Field.Label>
        <Field.Description>Paste the full terminal command.</Field.Description>
        <Textarea
          value={draft.launchCommand}
          rows={2}
          placeholder="npx -y chrome-devtools-mcp@latest"
          required
          onBlur={validateCommand}
          onInput={onCommandInput}
        />
        {If(commandError, (message) => (
          <Field.ErrorMessage>{message}</Field.ErrorMessage>
        ))}
      </Field>
      <AdvancedToggle showAdvanced={showAdvanced} label={advancedLabel} onToggle={onToggle} />
      {If(showAdvanced, () => (
        <>
          <PairTextarea field={env} label="Environment" placeholder="MODE=production" />
          <PairTextarea field={secretEnv} label="Secret environment" placeholder="API_KEY=..." />
        </>
      ))}
    </>
  );
}
