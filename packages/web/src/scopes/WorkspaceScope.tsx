import { AsyncCell, Cell, createScope, useScopeContext } from "retend";
import type { JSX } from "retend/jsx-runtime";

import {
  addWorkspaceRoot,
  listWorkspaceRoots,
  removeWorkspaceRoot,
  revealWorkspaceRoot,
  setWorkspaceRootEnabled,
} from "@/platform/desktopClient";
import { LOCAL_DEVICE, type DeviceId } from "@/platform/deviceScope";
import { errorMessage } from "@/utils/misc";

export interface WorkspaceRoot {
  path: string;
  enabled: boolean;
  exists: boolean;
}

interface WorkspaceState {
  /** The computer whose folders these are. */
  device: Cell<DeviceId>;
  roots: AsyncCell<WorkspaceRoot[]>;
  error: Cell<string | null>;
  busyPath: Cell<string | null>;
  addRoot: (path: string) => Promise<boolean>;
  toggleRoot: (root: WorkspaceRoot) => Promise<void>;
  removeRoot: (root: WorkspaceRoot) => Promise<void>;
  revealRoot: (root: WorkspaceRoot) => Promise<void>;
  revalidate: () => void;
  clearError: () => void;
}

interface WorkspaceStateProviderProps {
  /** The computer to read and change. This window's own unless a section names another one. */
  device?: Cell<DeviceId>;
  children: JSX.Children;
}

interface WorkspaceMutation {
  action: () => Promise<unknown>;
  refresh: boolean;
}

const WorkspaceStateScope = createScope<WorkspaceState>("WorkspaceState");

export function WorkspaceStateProvider(props: WorkspaceStateProviderProps) {
  const { children, device: chosen } = props;
  const device = chosen ?? Cell.source<DeviceId>(LOCAL_DEVICE);
  const activePath = Cell.source<string | null>(null);
  const mutation = Cell.task(async (input: WorkspaceMutation) => {
    await input.action();
    if (input.refresh) roots.revalidate();
  });
  const roots = Cell.derivedAsync((get) => {
    return listWorkspaceRoots<WorkspaceRoot[]>(get(device));
  });
  const busyPath = Cell.derived(() => (mutation.pending.get() ? activePath.get() : null));
  const error = Cell.derived(() => {
    const cause = mutation.error.get();
    return cause === null ? null : errorMessage(cause);
  });
  const revalidate = () => roots.revalidate();
  const clearError = () => mutation.error.set(null);
  const mutate = async (path: string, action: () => Promise<unknown>, refresh = true) => {
    if (mutation.pending.get()) return false;
    activePath.set(path);
    await mutation.runWith({ action, refresh });
    return mutation.error.get() === null;
  };

  const addRoot = (path: string) => mutate("add", () => addWorkspaceRoot(device.get(), path));
  const toggleRoot = async (root: WorkspaceRoot) => {
    await mutate(root.path, () => setWorkspaceRootEnabled(device.get(), root.path));
  };
  const removeRoot = async (root: WorkspaceRoot) => {
    await mutate(root.path, () => removeWorkspaceRoot(device.get(), root.path));
  };
  const revealRoot = async (root: WorkspaceRoot) => {
    await mutate(root.path, () => revealWorkspaceRoot(device.get(), root.path), false);
  };

  const workspaceValue = {
    device,
    roots,
    error,
    busyPath,
    addRoot,
    toggleRoot,
    removeRoot,
    revealRoot,
    revalidate,
    clearError,
  };

  return (
    <WorkspaceStateScope.Provider value={workspaceValue}>{children}</WorkspaceStateScope.Provider>
  );
}

export function useWorkspaceState() {
  return useScopeContext(WorkspaceStateScope);
}
