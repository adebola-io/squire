import { Cell, If } from "retend";
import { Button, Dialog, Loader, ModalHeading } from "squire-ui";

import { usePluginState, type PluginPairingTarget } from "@/scopes/PluginScope";

import { usePairingFlow } from "./usePairingFlow";

import classes from "./Plugins.module.css";

interface PluginConnectionModalProps {
  target: PluginPairingTarget;
  onClose: () => void;
}

function PluginConnectionModal(props: PluginConnectionModalProps) {
  const { target, onClose } = props;
  const { reloadDevice, refreshConnection } = usePluginState();
  const pairing = usePairingFlow(target.device, target.pluginId, {
    onConnected: () => {
      reloadDevice(target.device);
      refreshConnection();
      onClose();
    },
  });

  return (
    <div class={classes.pairingModal}>
      <ModalHeading
        title={`Link ${target.pluginName}`}
        subtitle={`Pair ${target.pluginName} with your phone to start syncing messages locally.`}
      />
      <div class={classes.pairingQrBox}>
        {If(pairing.qrPngBase64, {
          true: (png) => (
            <img
              src={`data:image/png;base64,${png}`}
              alt={`${target.pluginName} pairing QR code`}
              class={classes.pairingQrImage}
            />
          ),
          false: () => (
            <div class={classes.pairingQrLoading}>
              <Loader />
            </div>
          ),
        })}
      </div>
      {If(pairing.status, (message) => (
        <p class={classes.pairingStatus}>{message}</p>
      ))}
      {If(pairing.error, (message) => (
        <p class={classes.pairingError}>{message}</p>
      ))}
      <div class={classes.pairingActions}>
        {If(pairing.expired, () => (
          <Button type="button" onClick={pairing.refresh}>
            Refresh QR
          </Button>
        ))}
        <Button type="button" variant="outline" onClick={onClose}>
          Connect later
        </Button>
      </div>
    </div>
  );
}

/** Single host for the plugin pairing dialog, mounted once in the Plugins view. */
export function PluginConnectionModalHost() {
  const { pairingConnect } = usePluginState();
  const open = Cell.derived(() => pairingConnect.get() !== null);
  const close = () => pairingConnect.set(null);
  const handleOpenChange = (next: boolean) => {
    if (!next) close();
  };
  const dialogId = `plugin-pairing-${crypto.randomUUID()}`;

  return If(pairingConnect, (target) => (
    <Dialog id={dialogId} open={open} onOpenChange={handleOpenChange}>
      <Dialog.Content size="medium" ariaLabel={`Link ${target.pluginName}`}>
        <PluginConnectionModal target={target} onClose={close} />
      </Dialog.Content>
    </Dialog>
  ));
}
