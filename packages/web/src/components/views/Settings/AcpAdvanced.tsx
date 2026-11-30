import { Cell, If } from "retend";
import { quote } from "shell-quote";
import { Button, Field, Icon, Input } from "squire-ui";

import type { AcpStatusView } from "@/platform/desktopClient";
import { errorMessage } from "@/utils/misc";

import { parseMcpLaunchCommand } from "../Plugins/PluginModalMcpCommand";
import type { AcpConnectionState } from "./AcpConnection";
import { isWorking } from "./acpView";

import classes from "./Providers.module.css";

/** The configured command line, quoted as a shell would; empty when Squire finds `agy`. */
function savedCommand(view: AcpStatusView) {
  return view.command ? quote([view.command, ...view.args]) : "";
}

/** Drafts live outside the status read, so a refresh mid-edit keeps what was typed. */
function useAdvancedDrafts(acp: AcpConnectionState) {
  const command = Cell.source<string | null>(null);
  const cwd = Cell.source<string | null>(null);
  const commandError = Cell.source<string | null>(null);

  const setCommand = (next: string) => {
    Cell.batch(() => {
      command.set(next);
      commandError.set(null);
    });
  };
  const setCwd = (next: string) => {
    cwd.set(next);
  };
  const save = (view: AcpStatusView) => {
    const line = (command.get() ?? savedCommand(view)).trim();
    let launch: { command: string | null; args: string[] } = { command: null, args: [] };
    if (line !== "") {
      try {
        launch = parseMcpLaunchCommand(line);
      } catch (error) {
        commandError.set(errorMessage(error, "Check the command."));
        return;
      }
    }
    const folder = (cwd.get() ?? view.defaultCwd ?? "").trim();
    acp.saveConfig({
      command: launch.command,
      args: launch.args,
      defaultCwd: folder === "" ? null : folder,
    });
    Cell.batch(() => {
      command.set(null);
      cwd.set(null);
    });
  };
  const removeKey = () => {
    acp.saveConfig({ apiKey: "" });
  };

  return { command, cwd, commandError, setCommand, setCwd, save, removeKey };
}

type AdvancedDrafts = ReturnType<typeof useAdvancedDrafts>;

interface AcpAdvancedFormProps {
  acp: AcpConnectionState;
  view: AcpStatusView;
  drafts: AdvancedDrafts;
}

function AcpAdvancedForm(props: AcpAdvancedFormProps) {
  const { acp, view, drafts } = props;
  const busy = Cell.derived(() => isWorking(view) || acp.pending.get());
  const command = Cell.derived(() => drafts.command.get() ?? savedCommand(view));
  const cwd = Cell.derived(() => drafts.cwd.get() ?? view.defaultCwd ?? "");
  const commandInvalid = Cell.derived(() => drafts.commandError.get() !== null);

  return (
    <form
      class={[classes.form, classes.acpDisclosureBody]}
      onSubmit--prevent={() => drafts.save(view)}
    >
      <Field id="acp-command" invalid={commandInvalid} class={classes.field}>
        <Field.Label class={classes.fieldLabel}>Antigravity command</Field.Label>
        <Input
          type="text"
          value={command}
          placeholder="Found automatically"
          class={classes.input}
          onChange={drafts.setCommand}
        />
        <Field.Description class={classes.fieldHint}>
          Leave empty to use the <code>agy</code> Squire finds. To use another one, enter its full
          command, such as <code>/opt/agy/bin/agy acp</code>.
        </Field.Description>
        <Field.ErrorMessage class={classes.fieldError}>{drafts.commandError}</Field.ErrorMessage>
      </Field>
      <Field id="acp-cwd" class={classes.field}>
        <Field.Label class={classes.fieldLabel}>Working folder</Field.Label>
        <Input
          type="text"
          value={cwd}
          placeholder="Your first workspace folder"
          class={classes.input}
          onChange={drafts.setCwd}
        />
      </Field>
      {If(view.hasApiKey, () => (
        <div class={classes.acpKeyRow}>
          <span class={classes.fieldHint}>A Gemini API key is saved for Antigravity.</span>
          <Button
            type="button"
            variant="ghost"
            disabled={busy}
            class={classes.quietButton}
            onClick={drafts.removeKey}
          >
            Remove key
          </Button>
        </div>
      ))}
      <footer class={classes.formFooter}>
        <span />
        <Button type="submit" disabled={busy} class={classes.submitButton}>
          Save
        </Button>
      </footer>
    </form>
  );
}

interface AcpAdvancedProps {
  acp: AcpConnectionState;
}

/** Rarely needed overrides: which `agy` to run, where it works, and a saved API key. The
 * disclosure and the drafts sit outside the status read, so a refresh keeps both.
 */
export function AcpAdvanced(props: AcpAdvancedProps) {
  const { acp } = props;
  const drafts = useAdvancedDrafts(acp);

  return (
    <details class={classes.acpDisclosure}>
      <summary>
        <Icon name="caret" aria-hidden="true" />
        Advanced
      </summary>
      {If(acp.status, (view) => (
        <AcpAdvancedForm acp={acp} view={view} drafts={drafts} />
      ))}
    </details>
  );
}
