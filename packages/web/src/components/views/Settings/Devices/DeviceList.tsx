import { Cell, For } from "retend";

import { ErrorToast } from "@/components/ui/ErrorToast";
import type { PairedDevice, SshSession } from "@/platform/desktopClient";

import { DeviceRow, type RowActions } from "./DeviceRow";

import pageClasses from "../Providers.module.css";

/** Invitations carry their own id; every other entry is unique by fingerprint. */
const entryKey = (device: PairedDevice) => device.id ?? device.fingerprint;

interface DeviceListProps extends RowActions {
  id: string;
  heading: string;
  hint: string;
  entries: PairedDevice[];
  /** Open SSH sessions, shown on the device that opened them. */
  sessions: SshSession[];
  /** Fingerprint of the last attempted action, to place its error. */
  failed: Cell<string | null>;
  error: Cell<string | null>;
}

export function DeviceList(props: DeviceListProps) {
  const { id, heading, hint, entries, sessions, failed, error, busy, onRemove, onEndSsh } = props;
  const failure = Cell.derived(() => {
    const message = error.get();
    const target = failed.get();
    if (message === null) return null;
    return entries.some((entry) => entry.fingerprint === target) ? message : null;
  });

  return (
    <section aria-labelledby={id} class={pageClasses.providerGroup}>
      <header class={pageClasses.sectionHeader}>
        <h2 id={id}>{heading}</h2>
        <p>{hint}</p>
      </header>
      <ul class={pageClasses.providerList}>
        {For(
          entries,
          (device) => (
            <DeviceRow
              device={device}
              sessions={sessions.filter((session) => {
                return session.controllerFingerprint === device.fingerprint;
              })}
              busy={busy}
              onRemove={onRemove}
              onEndSsh={onEndSsh}
            />
          ),
          { key: entryKey },
        )}
      </ul>
      <ErrorToast error={failure} />
    </section>
  );
}
