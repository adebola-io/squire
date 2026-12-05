import { Cell, For, If } from "retend";
import { Button, Field, Icon, Input } from "squire-ui";

import type { AcpStatusView } from "@/platform/desktopClient";
import { secretInputAttributes } from "@/utils/secretField";

import type { AcpConnectionState } from "./AcpConnection";
import {
  isApiKeyMethod,
  isClaude,
  isWorking,
  primarySignIn,
  signInMethods,
  terminalSignIns,
} from "./acpView";

import classes from "./Providers.module.css";

interface AcpOtherSignInsProps {
  acp: AcpConnectionState;
  view: AcpStatusView;
}

/** Sign-in methods besides the main one: other accounts, an API key, or the terminal. */
export function AcpOtherSignIns(props: AcpOtherSignInsProps) {
  const { acp, view } = props;
  const primary = primarySignIn(view);
  const rest = signInMethods(view).filter((m) => m !== primary);
  const others = rest.filter((m) => !isApiKeyMethod(m));
  const keyMethod = rest.find(isApiKeyMethod) ?? null;
  const apiKey = Cell.source("");
  const busy = Cell.derived(() => isWorking(view) || acp.pending.get());
  const keyDisabled = Cell.derived(() => busy.get() || apiKey.get().trim() === "");

  const setKey = (next: string) => {
    apiKey.set(next);
  };
  const submitKey = () => {
    const key = apiKey.get().trim();
    if (keyMethod === null || key === "") return;
    acp.authenticate(keyMethod.id, key);
    apiKey.set("");
  };

  return (
    <details class={classes.acpDisclosure}>
      <summary>
        <Icon name="caret" aria-hidden="true" />
        {If(isClaude(view), {
          true: () => "How to sign in",
          false: () => "Other ways to sign in",
        })}
      </summary>
      <div class={classes.acpDisclosureBody}>
        {If(others.length > 0, () => (
          <div class={classes.chatgptActions}>
            {For(
              others,
              (method) => (
                <Button
                  variant="outline"
                  disabled={busy}
                  title={method.description ?? method.name}
                  onClick={() => acp.authenticate(method.id)}
                >
                  {method.name}
                </Button>
              ),
              { key: "id" },
            )}
          </div>
        ))}
        {If(keyMethod, (method) => (
          <form onSubmit--prevent={submitKey}>
            <Field id="acp-api-key" class={classes.field}>
              <Field.Label class={classes.fieldLabel}>{method.name}</Field.Label>
              <div class={classes.acpKeyRow}>
                <Input
                  {...secretInputAttributes()}
                  value={apiKey}
                  class={classes.input}
                  onChange={setKey}
                />
                <Button type="submit" variant="outline" disabled={keyDisabled}>
                  <Icon name="padlock" aria-hidden="true" />
                  Use key
                </Button>
              </div>
            </Field>
          </form>
        ))}
        <TerminalSignIns view={view} />
        {If(isClaude(view), {
          true: () => (
            <p class={classes.fieldHint}>
              Already signed in to Claude Code with the same configuration directory? Nothing more
              to do: choose Check again.
            </p>
          ),
          false: () => (
            <p class={classes.fieldHint}>
              You can also run <code>agy</code> in a terminal and sign in there, then choose Check
              again.
            </p>
          ),
        })}
      </div>
    </details>
  );
}

interface TerminalSignInsProps {
  view: AcpStatusView;
}

/** Claude Code keeps its login in the CLI, so Squire shows the commands instead. */
function TerminalSignIns(props: TerminalSignInsProps) {
  const { view } = props;
  const commands = terminalSignIns(view);
  if (commands.length === 0) return null;
  return (
    <div class={classes.acpCommands}>
      {For(
        commands,
        (signIn) => (
          <div>
            <p class={classes.fieldLabel}>{signIn.name}</p>
            <pre class={classes.acpCommand}>{signIn.command}</pre>
            <p class={classes.fieldHint}>{signIn.note}</p>
          </div>
        ),
        { key: "name" },
      )}
      <p class={classes.fieldHint}>Run it in a terminal, then choose Check again.</p>
    </div>
  );
}
