import { Cell } from "retend";
import { useLiveDate } from "retend-utils/hooks";

import {
  acceptPairingString,
  createPairingInvitation,
  endSshSession,
  getPairedDevices,
  getPairingIdentity,
  getSshSessions,
  getSshSettings,
  type SshSession,
  type SshSettings,
  unpairDevice,
  type PairedDevices,
  type PairingIdentityResponse,
  type PairingInvitation,
} from "@/platform/desktopClient";
import { onDesktopEvent } from "@/scopes/DesktopEventsScope";
import { debounce, errorMessage } from "@/utils/misc";

export interface DevicesSnapshot {
  identity: PairingIdentityResponse;
  devices: PairedDevices;
  ssh: SshSettings;
  sessions: SshSession[];
}

export type DevicesModel = ReturnType<typeof useDevices>;

interface EndSsh {
  fingerprint: string;
  sessions: string[];
}

export interface RowBusy {
  fingerprint: string;
  action: "remove" | "endSsh";
}

const failure = (cause: unknown) => (cause === null ? null : errorMessage(cause));

/**
 * Ask for a string before this little is left. The server reuses its open invitation while
 * half of its ten minutes remain, so asking sooner than that would return the same string.
 */
const RENEW_BEFORE_MS = 4 * 60_000;

/** Pairing identity, a fresh pairing string, device lists and open SSH sessions, kept current by events. */
export function useDevices() {
  const snapshot = Cell.derivedAsync(async (_get, signal): Promise<DevicesSnapshot> => {
    const [identity, devices, ssh, { sessions }] = await Promise.all([
      getPairingIdentity(signal),
      getPairedDevices(signal),
      getSshSettings(signal),
      getSshSessions(signal),
    ]);
    return { identity, devices, ssh, sessions };
  });

  const refresh = debounce(() => snapshot.revalidate(), 50);
  onDesktopEvent("remote", refresh);
  onDesktopEvent("ssh", refresh);
  // Recover changes missed while the event socket was down.
  onDesktopEvent("connection.opened", refresh);

  const loadError = Cell.derived(() => failure(snapshot.error.get()));

  // The string is asked for only while Add device is open: an open invitation
  // keeps this device trying to finish pairings, and the server hands every
  // request the same string until half its life is gone.
  const showing = Cell.source(false);
  const invitation = Cell.source<PairingInvitation | null>(null);
  const issueTask = Cell.task(async (_: null) => {
    const created = await createPairingInvitation();
    invitation.set(created);
    refresh();
    return created;
  });
  const inviteError = Cell.derived(() => failure(issueTask.error.get()));
  // Checked against the wall clock rather than a timeout: timers stop while the
  // computer sleeps, which left an expired string on screen after waking.
  const now = useLiveDate(5_000);
  const invitationLeft = Cell.derived(() => {
    const current = invitation.get();
    return current === null ? 0 : current.expiresAt * 1000 - now.get().getTime();
  });
  const renewDue = Cell.derived(() => showing.get() && invitationLeft.get() < RENEW_BEFORE_MS);
  /** The string to show and copy; empty until a usable one arrives. */
  const pairingString = Cell.derived(() => {
    const current = invitation.get();
    return current === null || invitationLeft.get() <= 0 ? "" : current.pairingString;
  });

  const pairText = Cell.source("");
  const notice = Cell.source<string | null>(null);
  const pairTask = Cell.task(async (value: string) => {
    const result = await acceptPairingString(value);
    Cell.batch(() => {
      pairText.set("");
      notice.set(result.changed ? null : "That pairing string was already accepted.");
    });
    refresh();
    return result;
  });
  const pairError = Cell.derived(() => failure(pairTask.error.get()));

  // A row is busy while its device is being removed or its SSH sessions ended.
  const busy = Cell.source<RowBusy | null>(null);
  const attempt = Cell.source<string | null>(null);
  const unpairTask = Cell.task(async (fingerprint: string) => {
    Cell.batch(() => {
      attempt.set(fingerprint);
      busy.set({ fingerprint, action: "remove" });
    });
    try {
      const result = await unpairDevice(fingerprint);
      refresh();
      return result;
    } finally {
      busy.set(null);
    }
  });
  const endTask = Cell.task(async (target: EndSsh) => {
    Cell.batch(() => {
      attempt.set(target.fingerprint);
      busy.set({ fingerprint: target.fingerprint, action: "endSsh" });
    });
    try {
      // Each session sends `ssh` as it closes, which reloads the list.
      await Promise.all(target.sessions.map(endSshSession));
    } finally {
      busy.set(null);
    }
  });
  const rowError = Cell.derived(() => failure(unpairTask.error.get() ?? endTask.error.get()));
  const failed = Cell.derived(() => (rowError.get() === null ? null : attempt.get()));

  // While Add device is open, a string close to expiring is replaced in place.
  renewDue.listen((due) => {
    if (due && !issueTask.pending.get()) void issueTask.runWith(null);
  });

  /**
   * Have a usable pairing string before Add device opens, so the dialog opens complete. Null
   * when the current string is still good, so the dialog can open at once. A failure is left
   * in `inviteError` for the dialog to show.
   */
  const prepare = (): Promise<void> | null => {
    if (invitationLeft.get() >= RENEW_BEFORE_MS) return null;
    return issueTask.runWith(null).then(
      () => {},
      () => {},
    );
  };

  const pair = (value: string) => {
    if (pairTask.pending.get()) return;
    notice.set(null);
    void pairTask.runWith(value);
  };

  const rowIdle = () => !unpairTask.pending.get() && !endTask.pending.get();
  const remove = (fingerprint: string) => {
    if (!rowIdle()) return;
    unpairTask.error.set(null);
    endTask.error.set(null);
    void unpairTask.runWith(fingerprint);
  };
  const endSsh = (target: EndSsh) => {
    if (!rowIdle()) return;
    unpairTask.error.set(null);
    endTask.error.set(null);
    void endTask.runWith(target);
  };

  return {
    snapshot,
    loadError,
    retry: () => snapshot.revalidate(),
    showing,
    prepare,
    pairingString,
    inviteError,
    pairText,
    pairTask,
    pairError,
    notice,
    pair,
    busy,
    failed,
    rowError,
    remove,
    endSsh,
  };
}
