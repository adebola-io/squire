import { Cell, createScope, onSetup, useScopeContext } from "retend";
import type { JSX } from "retend/jsx-runtime";

import {
  applyUpdate,
  checkForUpdates,
  getUpdateStatus,
  type DesktopUpdateStatus,
} from "@/platform/desktopClient";
import { reloadWindow } from "@/platform/host";
import { onDesktopEvent } from "@/scopes/DesktopEventsScope";

type UpdateContext = ReturnType<typeof useUpdateState>;
const UpdateScope = createScope<UpdateContext>("Update");

function useUpdateState() {
  const status = Cell.source<DesktopUpdateStatus | null>(null);
  const error = Cell.source<string | null>(null);
  let awaitingRestart = false;

  const syncStatus = (next: DesktopUpdateStatus) => {
    if (next.state === "restarting") {
      awaitingRestart = true;
    } else if (next.state === "failed" || next.state === "restart_required") {
      awaitingRestart = false;
    } else if (awaitingRestart && next.state === "idle") {
      awaitingRestart = false;
      reloadWindow();
      return;
    }
    Cell.batch(() => {
      status.set(next);
      if ((next.state === "failed" || next.state === "restart_required") && next.error !== null) {
        error.set(next.error);
      } else if (next.state !== "failed" && next.state !== "restart_required") {
        error.set(null);
      }
    });
  };

  const refreshTask = Cell.task(async () => {
    const next = await getUpdateStatus();
    syncStatus(next);
    return next;
  });

  const checkTask = Cell.task(async () => {
    error.set(null);
    try {
      const next = await checkForUpdates();
      syncStatus(next);
      return next;
    } catch (cause) {
      error.set(cause instanceof Error ? cause.message : "Could not check for updates.");
      return null;
    }
  });

  const applyTask = Cell.task(async () => {
    error.set(null);
    try {
      const next = await applyUpdate();
      syncStatus(next);
      return next;
    } catch (cause) {
      awaitingRestart = false;
      error.set(cause instanceof Error ? cause.message : "Could not start the update.");
      return null;
    }
  });

  onSetup(() => {
    void refreshTask.runWith(null);
  });

  onDesktopEvent("update.status", (event) => {
    syncStatus(event.status);
  });

  onDesktopEvent("connection.opened", () => {
    if (awaitingRestart) {
      awaitingRestart = false;
      reloadWindow();
      return;
    }
    void refreshTask.runWith(null);
  });

  const checking = Cell.derived(
    () => checkTask.pending.get() || status.get()?.state === "checking",
  );
  const updating = Cell.derived(() => {
    if (applyTask.pending.get()) return true;
    const state = status.get()?.state;
    return state === "downloading" || state === "installing" || state === "restarting";
  });
  const updateAvailable = Cell.derived(() => status.get()?.updateAvailable ?? false);
  const canUpdate = Cell.derived(() => status.get()?.canUpdate ?? false);
  const restartRequired = Cell.derived(() => status.get()?.state === "restart_required");

  const check = () => {
    if (checking.peek() || updating.peek()) return;
    void checkTask.runWith(null);
  };

  const apply = () => {
    if (updating.peek() || !canUpdate.peek()) return;
    void applyTask.runWith(null);
  };

  return {
    status,
    error,
    checking,
    updating,
    updateAvailable,
    canUpdate,
    restartRequired,
    check,
    apply,
  };
}

interface UpdateProviderProps {
  children: JSX.Children;
}

export function UpdateProvider(props: UpdateProviderProps) {
  const { children } = props;
  const value = useUpdateState();
  return <UpdateScope.Provider value={value}>{children}</UpdateScope.Provider>;
}

export function useUpdate() {
  return useScopeContext(UpdateScope);
}
