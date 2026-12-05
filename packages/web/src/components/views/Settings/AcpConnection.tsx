import { Await, Cell, If } from "retend";
import { Icon } from "squire-ui";

import { ErrorToast } from "@/components/ui/ErrorToast";
import { LoadingState } from "@/components/ui/LoadingState";
import {
  authenticateAcpProvider,
  getAcpStatus,
  installAcpCli,
  logoutAcpProvider,
  probeAcpProvider,
  updateAcpConfig,
  type AcpStatusView,
  type DesktopProviderProfile,
  type UpdateAcpConfigInput,
} from "@/platform/desktopClient";
import { LOCAL_DEVICE } from "@/platform/deviceScope";
import { onEventFrom } from "@/scopes/DesktopEventsScope";

import { AcpActions, CheckAgain } from "./AcpActions";
import { AcpAdvanced } from "./AcpAdvanced";
import { AcpOtherSignIns } from "./AcpConnectionSections";
import { headline, installLabel, isClaude } from "./acpView";
import { useSettings } from "./SettingsScope";

import classes from "./Providers.module.css";

type AcpMutation = () => Promise<unknown>;

export function useAcpConnection(profileId: string) {
  const { device, failure } = useSettings();
  const status = Cell.derivedAsync(async (get, signal) => {
    return await getAcpStatus(get(device), profileId, signal);
  });
  // Each change is read back through `status`, so the page never shows a reply older than it.
  const action = Cell.task(async (run: AcpMutation) => {
    await run();
    status.revalidate();
  });

  /** Installing, signing in and settings change only on the computer itself. */
  const local = Cell.derived(() => device.get() === LOCAL_DEVICE);
  const loadError = Cell.derived(() => {
    const err = status.error.get();
    return err === null ? null : failure(err);
  });
  const actionError = Cell.derived(() => {
    const err = action.error.get() ?? status.error.get();
    return err === null ? null : failure(err);
  });
  const run = (mutation: AcpMutation) => {
    void action.runWith(mutation);
  };
  const reload = () => status.revalidate();
  const probe = () => run(() => probeAcpProvider(device.get(), profileId));
  const install = () => run(() => installAcpCli(device.get(), profileId));
  const saveConfig = (input: UpdateAcpConfigInput) => {
    run(() => updateAcpConfig(device.get(), profileId, input));
  };
  const authenticate = (methodId: string, apiKey?: string) => {
    run(() => authenticateAcpProvider(device.get(), profileId, { methodId, apiKey }));
  };
  const logout = () => run(() => logoutAcpProvider(device.get(), profileId));

  onEventFrom(device, "acp.changed", (event) => {
    if (event.profileId === profileId) reload();
  });

  return {
    status,
    local,
    pending: action.pending,
    loadError,
    actionError,
    reload,
    probe,
    install,
    saveConfig,
    authenticate,
    logout,
  };
}

export type AcpConnectionState = ReturnType<typeof useAcpConnection>;

interface AcpPanelProps {
  acp: AcpConnectionState;
  view: AcpStatusView;
  label: string;
}

/** The connection as it stands: what it is, and what to do about it. */
function AcpPanel(props: AcpPanelProps) {
  const { acp, view, label } = props;
  const { title, text } = headline(view);
  const failed = view.status === "error";
  const textClass = failed ? classes.acpOutput : undefined;
  const textRole = failed ? "alert" : undefined;
  const install = Cell.derived(() => (acp.local.get() ? installLabel(view) : null));
  // Sign-in help stays within reach once a Claude Code session is ready, since
  // the login lives in the user's terminal, not in Squire.
  const signInHelp = view.status === "auth_required" || (isClaude(view) && view.status === "ready");
  const otherSignIns = Cell.derived(() => acp.local.get() && signInHelp);

  return (
    <section
      aria-label={label}
      aria-busy={view.status === "checking"}
      class={classes.chatgptConnection}
    >
      <div class={classes.chatgptHeading}>
        <div>
          <h3 class={classes.acpTitle}>
            {If(view.status === "ready", () => (
              <Icon name="checkmark" aria-hidden="true" />
            ))}
            {title}
          </h3>
          <p role={textRole} class={textClass}>
            {text}
          </p>
        </div>
      </div>
      {If(acp.local, {
        true: () => <AcpActions acp={acp} view={view} install={install} />,
        false: () => (
          <>
            <div data-quiet="true" class={classes.chatgptActions}>
              <CheckAgain acp={acp} view={view} />
            </div>
            <p class={classes.fieldHint}>
              {If(isClaude(view), {
                true: () => "To set up or sign in, open Squire on that computer.",
                false: () =>
                  "To install Antigravity, sign in or change its settings, open Squire on that computer.",
              })}
            </p>
          </>
        ),
      })}
      {If(install, () => (
        <p class={classes.fieldHint}>
          Runs Google's official installer, which puts <code>agy</code> in <code>~/.local/bin</code>{" "}
          and adds it to your PATH.
        </p>
      ))}
      <ErrorToast error={acp.actionError} />
      {If(otherSignIns, () => (
        <AcpOtherSignIns acp={acp} view={view} />
      ))}
    </section>
  );
}

interface AcpConnectionProps {
  profile: DesktopProviderProfile;
}

/** Connection tab for Google Antigravity: one state, one main action, details on request. */
export function AcpConnection(props: AcpConnectionProps) {
  const { profile } = props;
  const acp = useAcpConnection(profile.id);
  const label = `${profile.displayName} connection`;

  // Only the first read waits behind Await. A later one keeps the panel up until it lands, and
  // Advanced sits outside that read so its open state and drafts survive it.
  return (
    <Await
      fallback={
        <LoadingState
          region
          label={`Checking ${profile.displayName}…`}
          error={acp.loadError}
          onRetry={acp.reload}
        />
      }
    >
      <div class={classes.acpStack}>
        {If(acp.status, (view) => (
          <AcpPanel acp={acp} view={view} label={label} />
        ))}
        {If(acp.local, () => (
          <AcpAdvanced acp={acp} />
        ))}
      </div>
    </Await>
  );
}
