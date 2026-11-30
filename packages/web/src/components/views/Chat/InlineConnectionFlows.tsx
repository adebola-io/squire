import { Cell, If, onSetup } from "retend";
import { Button, Loader } from "squire-ui";

import { usePairingFlow } from "@/components/views/Plugins/usePairingFlow";
import { connectOAuth, reauthorizeMcp } from "@/platform/desktopClient";
import { openExternalPopup, type ExternalPopupHandle } from "@/platform/host";

import type { InlineConnectionCardProps } from "./InlineConnectionCard";

import classes from "./WorkLog.module.css";

interface OAuthReconnectInput {
  popup: ExternalPopupHandle | null;
}

export function InlinePairingBody(props: InlineConnectionCardProps) {
  const { prompt, device, onCancel } = props;
  const { pluginId, pluginName } = prompt;
  const pairing = usePairingFlow(device, pluginId, {
    scanHint: "Scan with your phone to continue.",
    connectedStatus: "Connected. Resuming…",
  });

  return (
    <>
      <div class={classes.authQrArea}>
        {If(pairing.qrPngBase64, {
          true: (png) => (
            <img
              src={`data:image/png;base64,${png}`}
              alt={`${pluginName} pairing QR code`}
              class={classes.authQrImage}
            />
          ),
          false: () => (
            <div class={classes.authQrLoading}>
              <Loader />
            </div>
          ),
        })}
      </div>
      {If(pairing.status, (text) => (
        <p class={classes.authCardStatus}>{text}</p>
      ))}
      {If(pairing.error, (message) => (
        <p class={classes.authCardError}>{message}</p>
      ))}
      <div class={classes.authCardActions}>
        {If(pairing.expired, () => (
          <Button type="button" onClick={pairing.refresh}>
            Refresh QR
          </Button>
        ))}
        <Button type="button" variant="ghost" onClick={onCancel}>
          Cancel
        </Button>
      </div>
    </>
  );
}

export function InlineOAuthBody(props: InlineConnectionCardProps) {
  const { prompt, device, onCancel } = props;
  const { pluginId, pluginName, kind, reason } = prompt;
  const authorize = kind === "mcp_oauth" ? reauthorizeMcp : connectOAuth;
  const isReconnect = /\breconnect\b/i.test(reason);
  const verb = isReconnect ? "Reconnect" : "Connect";
  const progressVerb = isReconnect ? "Reconnecting…" : "Connecting…";
  const status = Cell.source<string | null>(null);
  const connect = Cell.task(async (input: OAuthReconnectInput | null, signal: AbortSignal) => {
    if (input === null) return;
    if (!input.popup) {
      throw new Error(`Allow pop-ups to ${verb.toLowerCase()} this Plugin.`);
    }
    try {
      await authorize(device.peek(), pluginId, input.popup, signal);
      if (!signal.aborted) status.set("Connected. Resuming…");
    } catch (cause) {
      if (signal.aborted) return;
      status.set(null);
      throw cause instanceof Error ? cause : new Error(`Could not ${verb.toLowerCase()}.`);
    }
  });
  const error = Cell.derived(() => connect.error.get()?.message ?? null);

  const onOAuthClick = () => {
    // Open popup synchronously inside the click handler so browsers do not block it.
    const popup = openExternalPopup("squire-plugin-oauth", "popup=yes,width=520,height=720");
    void connect.runWith({ popup });
  };

  onSetup(() => () => {
    void connect.runWith(null);
  });

  return (
    <>
      {If(status, (text) => (
        <p class={classes.authCardStatus}>{text}</p>
      ))}
      {If(error, (message) => (
        <p class={classes.authCardError}>{message}</p>
      ))}
      <div class={classes.authCardActions}>
        <Button type="button" disabled={connect.pending} onClick={onOAuthClick}>
          {If(connect.pending, {
            true: () => progressVerb,
            false: () => `${verb} ${pluginName}`,
          })}
        </Button>
        <Button type="button" variant="ghost" onClick={onCancel}>
          Cancel
        </Button>
      </div>
    </>
  );
}
