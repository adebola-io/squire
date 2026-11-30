import { Cell, If, onSetup, Switch } from "retend";
import { Button, Dialog, Loader, ModalHeading } from "squire-ui";

import { connectMarketplaceMcp, installMarketplaceMcpCandidate } from "@/platform/desktopClient";
import type { DesktopMarketplaceEntry } from "@/platform/desktopClient";
import { LOCAL_DEVICE, type DeviceId } from "@/platform/deviceScope";
import { useColorScheme } from "@/scopes/ColorSchemeScope";
import { useDevices } from "@/scopes/DevicesScope";
import { deviceLabel, usePluginState } from "@/scopes/PluginScope";

import { MarketplaceMcpFooter } from "./MarketplaceMcpFooter";
import { MarketplaceMcpAuthorize, MarketplaceMcpSetup } from "./MarketplaceMcpSteps";
import { useMcpCandidateFlow } from "./PluginMcpCandidateFlow";
import { createSecretDraftStore } from "./PluginModalDrafts";
import { PluginModalMcpReviewActions } from "./PluginModalMcpReviewActions";

import classes from "./Plugins.module.css";

interface MarketplaceMcpConnectProps {
  entry: DesktopMarketplaceEntry;
  /** The computer the connector is added to. */
  device?: DeviceId;
  iconTrigger?: boolean;
  retry?: boolean;
}

type Step = "setup" | "connecting" | "authorize" | "review" | "error";

const STEP_COPY: Record<Step, readonly [string, string]> = {
  setup: ["Connect", "Enter the credentials required by this server."],
  connecting: ["Connecting to", "Discovering the actions available from this server."],
  error: ["Couldn’t connect to", "The connection failed. Review the error and retry when ready."],
  authorize: ["Sign in to", "Authorize access in your browser to continue."],
  review: ["Review", "Confirm the actions before adding this connector."],
};

/** One connection attempt on one computer; it lives exactly as long as its dialog. */
function useMcpInstallation(
  entry: DesktopMarketplaceEntry,
  device: Cell<DeviceId>,
  onClose: () => void,
) {
  const { reloadDevice } = usePluginState();
  const step = Cell.source<Step>("setup");
  const mcp = useMcpCandidateFlow(device);
  const { candidate, authorization } = mcp;
  const error = Cell.source<string | null>(null);
  const executablePath = Cell.source("");
  const secrets = createSecretDraftStore();
  let closed = false;

  const connect = Cell.task(async () => {
    const token = mcp.attempt.get();
    Cell.batch(() => {
      error.set(null);
      step.set("connecting");
    });
    try {
      const credentials: Record<string, string> = {};
      for (const secret of entry.manifest.secrets) {
        const value = secrets.get(entry.manifest.id, secret.name);
        if (value) credentials[secret.name] = value;
      }
      const trimmedPath = executablePath.get().trim();
      const response = await connectMarketplaceMcp(device.get(), {
        id: entry.manifest.id,
        credentials,
        ...(trimmedPath ? { executablePath: trimmedPath } : {}),
      });
      if ((await mcp.accept(response, token, () => step.set("authorize"))) && !closed) {
        step.set("review");
      }
    } catch (cause) {
      if (!closed && token === mcp.attempt.get()) {
        Cell.batch(() => {
          error.set(cause instanceof Error ? cause.message : "Connection failed.");
          step.set("error");
        });
      }
    }
  });

  /** Leaves the flow; `cancel` releases a candidate the server has not claimed. */
  const finish = (cancel: boolean) => {
    if (closed) return;
    closed = true;
    mcp.clear(cancel);
    onClose();
  };

  const install = Cell.task(async () => {
    const current = candidate.get();
    if (!current) return;
    const token = mcp.attempt.get();
    const isCurrent = () => !closed && mcp.attempt.get() === token && candidate.get() === current;
    try {
      await installMarketplaceMcpCandidate(device.get(), current.candidateId);
      if (isCurrent()) {
        reloadDevice(device.get());
        finish(false);
      }
    } catch (cause) {
      if (isCurrent()) {
        mcp.clear(true);
        Cell.batch(() => {
          step.set("error");
          error.set(cause instanceof Error ? cause.message : "Installation could not be started.");
        });
      }
    }
  });

  const reconnect = () => void connect.runWith(null);
  /** Servers that need no input connect straight away. */
  const start = () => {
    if (entry.manifest.secrets.length === 0) reconnect();
  };
  /** Credentials and local executables can be corrected; others just reconnect. */
  const retry = () => {
    error.set(null);
    if (entry.manifest.secrets.length > 0 || entry.manifest.mcpTransport === "stdio") {
      step.set("setup");
    } else {
      reconnect();
    }
  };

  return {
    step,
    candidate,
    authorization,
    error,
    executablePath,
    secrets,
    connect,
    install,
    close: () => finish(true),
    start,
    retry,
    submit: reconnect,
  };
}

export type MarketplaceMcpFlow = ReturnType<typeof useMcpInstallation>;

interface MarketplaceMcpDialogProps {
  entry: DesktopMarketplaceEntry;
  device: DeviceId;
}

function MarketplaceMcpDialog(props: MarketplaceMcpDialogProps) {
  const { entry, device } = props;
  const { devices, mcpConnect } = usePluginState();
  const { multiple } = useDevices();
  const scheme = useColorScheme();
  const target = Cell.source<DeviceId>(device);
  const open = Cell.source(true);
  const flow = useMcpInstallation(entry, target, () => mcpConnect.set(null));
  const iconUrl = Cell.derived(() => `${entry.iconUrl}?variant=${scheme.get()}`);
  const title = Cell.derived(() => `${STEP_COPY[flow.step.get()][0]} ${entry.manifest.name}`);
  const subtitle = Cell.derived(() => {
    const copy =
      flow.step.get() === "setup" && entry.manifest.mcpTransport === "stdio"
        ? "Use the installed CLI, or supply its executable path."
        : STEP_COPY[flow.step.get()][1];
    return multiple.get() ? `${copy} On ${deviceLabel(devices.get(), device)}.` : copy;
  });
  const connectionType = entry.manifest.mcpTransport === "streamable_http" ? "Remote" : "Local";
  const handleOpenChange = (next: boolean) => {
    if (!next) flow.close();
  };

  onSetup(() => {
    flow.start();
    // Leaving the plugins view mid-flow releases the pending candidate.
    return flow.close;
  });

  return (
    <Dialog
      id={`marketplace-mcp-${entry.manifest.id}-${device}`}
      open={open}
      onOpenChange={handleOpenChange}
    >
      <Dialog.Content
        size="larger"
        ariaLabel={`Connect ${entry.manifest.name}`}
        class={classes.addPluginDialog}
      >
        <form class={classes.addPluginModal} onSubmit--prevent={flow.submit}>
          <div class={classes.modalBody}>
            <ModalHeading title={title} subtitle={subtitle} />
            <div class={classes.marketplaceMcpIdentity}>
              <span class={classes.pluginIconFrame} style={{ color: entry.manifest.themeColor }}>
                <img src={iconUrl} alt="" aria-hidden="true" class={classes.pluginIcon} />
              </span>
              <div>
                <strong>{entry.manifest.name}</strong>
                <span>{connectionType} MCP server</span>
              </div>
            </div>
            {Switch(flow.step, {
              setup: () => (
                <MarketplaceMcpSetup
                  entry={entry}
                  executablePath={flow.executablePath}
                  secrets={flow.secrets}
                  onExecutablePathChange={(next) => flow.executablePath.set(next)}
                />
              ),
              connecting: () => (
                <div role="status" aria-live="polite" class={classes.marketplaceMcpProgress}>
                  <Loader
                    size="small"
                    label="Connecting to MCP server"
                    class={classes.marketplaceMcpLoader}
                  />
                  <p>Contacting the server and reading its available actions…</p>
                </div>
              ),
              error: () => null,
              authorize: () => <MarketplaceMcpAuthorize authorization={flow.authorization} />,
              review: () =>
                If(flow.candidate, (candidate) => (
                  <PluginModalMcpReviewActions
                    actions={candidate.actions}
                    connection={candidate.connection}
                  />
                )),
            })}
          </div>
          <MarketplaceMcpFooter flow={flow} />
        </form>
      </Dialog.Content>
    </Dialog>
  );
}

/**
 * The one connection dialog for the plugins view. It belongs to the plugin
 * scope rather than to a card, so refreshing the catalog never re-creates an
 * open flow, and it remembers which computer it would add the connector to.
 */
export function MarketplaceMcpDialogHost() {
  const { mcpConnect } = usePluginState();
  return If(mcpConnect, (target) => (
    <MarketplaceMcpDialog entry={target.entry} device={target.device} />
  ));
}

/** Opens the connection dialog for one computer: the current one unless a listing names another. */
export function MarketplaceMcpConnect(props: MarketplaceMcpConnectProps) {
  const { entry, device = LOCAL_DEVICE, iconTrigger = false, retry = false } = props;
  const { mcpConnect } = usePluginState();
  const begin = () => mcpConnect.set({ entry, device });
  const actionLabel = `${retry ? "Retry" : "Connect"} ${entry.manifest.name}`;
  const buttonLabel = retry ? "Retry connection" : "Connect";
  const failed = retry || undefined;
  return If(iconTrigger, {
    true: () => (
      <button
        type="button"
        data-failed={failed}
        aria-label={actionLabel}
        title={actionLabel}
        class={classes.marketplaceCardAction}
        onClick={begin}
      >
        {If(retry, {
          true: () => <span aria-hidden="true">!</span>,
          false: () => (
            <span aria-hidden="true" class={classes.marketplaceCardPlus}>
              +
            </span>
          ),
        })}
      </button>
    ),
    false: () => (
      <Button type="button" onClick={begin}>
        {buttonLabel}
      </Button>
    ),
  });
}
