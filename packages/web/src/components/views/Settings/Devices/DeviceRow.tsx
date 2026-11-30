import { Cell, If } from "retend";
import { Button } from "squire-ui";

import { DeviceIcon } from "@/components/ui/DeviceIcon/DeviceIcon";
import type { PairedDevice, SshSession } from "@/platform/desktopClient";
import { formatDateRelative } from "@/utils/date";

import type { RowBusy } from "./useDevices";

import pageClasses from "../Providers.module.css";
import classes from "./Devices.module.css";

export interface RowActions {
  /** The row whose removal or SSH ending is running. */
  busy: Cell<RowBusy | null>;
  onRemove: (fingerprint: string) => void;
  onEndSsh: (target: { fingerprint: string; sessions: string[] }) => void;
}

interface DeviceRowProps extends RowActions {
  device: PairedDevice;
  sessions: SshSession[];
}

/** What the device is doing here now, if anything. */
function status(device: PairedDevice, sessions: SshSession[]) {
  if (typeof device.expiresAt === "number") return "Waiting to finish pairing";
  const [first] = sessions;
  if (first === undefined) return null;
  if (sessions.length > 1) return `${sessions.length} SSH sessions open`;
  return `SSH open since ${formatDateRelative(new Date(first.startedAt).toISOString())}`;
}

export function DeviceRow(props: DeviceRowProps) {
  const { device, sessions, busy, onRemove, onEndSsh } = props;
  const { fingerprint, name, kind } = device;
  const line = status(device, sessions);
  const removing = Cell.derived(() => {
    const current = busy.get();
    return current?.fingerprint === fingerprint && current.action === "remove";
  });
  const ending = Cell.derived(() => {
    const current = busy.get();
    return current?.fingerprint === fingerprint && current.action === "endSsh";
  });
  const working = Cell.derived(() => busy.get()?.fingerprint === fingerprint);

  const endSsh = () => {
    onEndSsh({ fingerprint, sessions: sessions.map((session) => session.id) });
  };
  const remove = () => {
    onRemove(fingerprint);
  };

  return (
    <li aria-busy={working} class={classes.row}>
      <DeviceIcon kind={kind} />
      <span class={classes.rowText}>
        <span title={name} class={classes.rowTitle}>
          {name}
        </span>
        {If(line, (text) => (
          <span title={text} class={classes.rowMeta}>
            {text}
          </span>
        ))}
      </span>
      <span class={classes.rowActions}>
        {If(sessions.length > 0, () => (
          <Button
            variant="ghost"
            loading={ending}
            disabled={working}
            aria-label={`End SSH from ${name}`}
            class={pageClasses.quietButton}
            onClick={endSsh}
          >
            End SSH
          </Button>
        ))}
        <Button
          variant="ghost"
          loading={removing}
          disabled={working}
          aria-label={`Remove ${name}`}
          class={pageClasses.quietButton}
          onClick={remove}
        >
          Remove
        </Button>
      </span>
    </li>
  );
}
