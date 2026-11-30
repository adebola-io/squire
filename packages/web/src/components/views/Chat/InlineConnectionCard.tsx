import { If, type Cell } from "retend";

import type { ActiveAuthPrompt } from "@/platform/desktopEvents";
import type { DeviceId } from "@/platform/deviceScope";

import { ChatToolIcon } from "./ChatToolIcon";
import { InlineOAuthBody, InlinePairingBody } from "./InlineConnectionFlows";

import classes from "./WorkLog.module.css";

export interface InlineConnectionCardProps {
  prompt: ActiveAuthPrompt;
  device: Cell<DeviceId>;
  onCancel: () => void;
}

/**
 * Inline mid-chat card shown while a paused `squire action` waits for a plugin
 * to connect or reconnect (`oauth` popup or `pairing` QR code).
 */
export function InlineConnectionCard(props: InlineConnectionCardProps) {
  const { prompt, device, onCancel } = props;
  const { pluginId, pluginName, kind, reason } = prompt;
  const isPairing = kind === "pairing";
  const verb = /\breconnect\b/i.test(reason) ? "Reconnect" : "Connect";
  const title = isPairing ? `Link ${pluginName}` : `${verb} ${pluginName}`;

  return (
    <div class={classes.authCard}>
      <div class={classes.authCardHeader}>
        <span aria-hidden="true" class={classes.authCardIcon}>
          <ChatToolIcon name="extension" pluginId={pluginId} />
        </span>
        <div class={classes.authCardCopy}>
          <p class={classes.authCardTitle}>{title}</p>
          <p class={classes.authCardReason}>{reason}</p>
        </div>
      </div>
      {If(isPairing, {
        true: () => <InlinePairingBody prompt={prompt} device={device} onCancel={onCancel} />,
        false: () => <InlineOAuthBody prompt={prompt} device={device} onCancel={onCancel} />,
      })}
    </div>
  );
}
