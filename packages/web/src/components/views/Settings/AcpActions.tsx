import { Cell, If } from "retend";
import { Button, Icon } from "squire-ui";

import type { AcpStatusView } from "@/platform/desktopClient";

import type { AcpConnectionState } from "./AcpConnection";
import { canSignOut, isWorking, primarySignIn } from "./acpView";

import classes from "./Providers.module.css";

interface CheckAgainProps {
  acp: AcpConnectionState;
  view: AcpStatusView;
}

export function CheckAgain(props: CheckAgainProps) {
  const { acp, view } = props;
  const busy = Cell.derived(() => isWorking(view) || acp.pending.get());
  return (
    <Button variant="ghost" disabled={busy} onClick={acp.probe}>
      <Icon name="refresh" aria-hidden="true" />
      Check again
    </Button>
  );
}

interface AcpActionsProps extends CheckAgainProps {
  /** The install or update button's label, when installing would help. */
  install: Cell<string | null>;
}

/** The one main action for the current state, then quieter ones. */
export function AcpActions(props: AcpActionsProps) {
  const { acp, view, install } = props;
  const busy = Cell.derived(() => isWorking(view) || acp.pending.get());
  const signIn = view.status === "auth_required" ? primarySignIn(view) : null;
  const failed = view.status === "error";
  const signOut = view.status === "ready" && canSignOut(view);
  // With no filled button in the row, the ghost labels line up with the text above.
  const quiet = Cell.derived(() => install.get() === null && signIn === null && !failed);

  return (
    <div data-quiet={quiet} class={classes.chatgptActions}>
      {If(install, (label) => (
        <Button disabled={busy} loading={acp.pending} onClick={acp.install}>
          {label}
        </Button>
      ))}
      {If(signIn, (method) => (
        <Button disabled={busy} onClick={() => acp.authenticate(method.id)}>
          {If(method.name.toLowerCase().includes("google"), () => (
            <Icon name="google" aria-hidden="true" />
          ))}
          {method.name}
        </Button>
      ))}
      {If(failed, {
        true: () => (
          <Button disabled={busy} onClick={acp.probe}>
            Try again
          </Button>
        ),
        false: () => <CheckAgain acp={acp} view={view} />,
      })}
      {If(signOut, () => (
        <Button variant="ghost" disabled={busy} onClick={acp.logout}>
          <Icon name="signOut" aria-hidden="true" />
          Sign out
        </Button>
      ))}
    </div>
  );
}
