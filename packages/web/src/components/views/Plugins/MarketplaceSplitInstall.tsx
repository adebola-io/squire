import { Menu } from "innate-ui";
import { Cell, For, If } from "retend";
import { Icon } from "squire-ui";

import { DeviceIcon } from "@/components/ui/DeviceIcon/DeviceIcon";
import { ErrorToast } from "@/components/ui/ErrorToast";
import {
  OptionsMenuContent,
  OptionsMenuItem,
  OptionsMenuSeparator,
  OptionsMenuText,
} from "@/components/ui/OptionsMenu";
import {
  cancelMarketplaceOperation,
  type DesktopMarketplaceEntry,
  type DesktopMarketplaceOperation,
} from "@/platform/desktopClient";
import { LOCAL_DEVICE, type DeviceId } from "@/platform/deviceScope";
import { useDevices } from "@/scopes/DevicesScope";
import { usePluginState, type DeviceListing } from "@/scopes/PluginScope";
import { useDerivedSync } from "@/utils/cells";

import { openAuthorizationPopup, useListingInstall } from "./marketplaceInstall";

import classes from "./Plugins.module.css";
import deviceClasses from "@/components/ui/Device/Device.module.css";

interface MarketplaceSplitInstallProps {
  entry: DesktopMarketplaceEntry;
}

interface ActiveOperation {
  device: DeviceId;
  operation: DesktopMarketplaceOperation;
}

const ACTIVE_STATUSES = new Set(["queued", "running", "cancelling"]);

/** Each menu row is replaced when its availability or installed state changes. */
const rowKey = (row: DeviceListing) =>
  `${row.device}|${row.installed}|${row.online}|${row.ready}|${row.update?.version ?? ""}`;

interface InstallChoiceProps {
  row: DeviceListing;
  verb: string;
  busy: Cell<boolean>;
  onRun: (row: DeviceListing) => void;
}

/** Installed devices stay visible; ones with a pending update can be updated from the menu too. */
function InstallChoice(props: InstallChoiceProps) {
  const { row, verb, busy, onRun } = props;
  const actionable = row.online && row.ready && (!row.installed || row.update !== null);
  const title = row.installed
    ? row.update
      ? `${row.name}: update to ${row.update.version} available`
      : `${row.name}: installed`
    : !row.online
      ? `${row.name} is offline`
      : !row.ready
        ? `${row.name} is still loading`
        : `${verb} on ${row.name}`;
  // One line: the word at the end says what already happened on that computer. An offline
  // computer is dimmed, silent, and cannot be chosen.
  const state = row.installed
    ? row.update
      ? "Update"
      : "Installed"
    : row.online && !row.ready
      ? "Loading…"
      : null;
  const disabled = Cell.derived(() => !actionable || busy.get());
  return (
    <OptionsMenuItem
      textValue={row.name}
      title={title}
      disabled={disabled}
      data-offline={!row.online}
      class={deviceClasses.menuRow}
      onClick={() => onRun(row)}
    >
      <Menu.Item.Start>
        <DeviceIcon kind={row.kind} />
      </Menu.Item.Start>
      <OptionsMenuText name={row.name} />
      <Menu.Item.End>
        {If(state, (word) => (
          <span class={classes.menuState}>{word}</span>
        ))}
      </Menu.Item.End>
    </OptionsMenuItem>
  );
}

function useActiveOperation(integrationId: string) {
  const { states } = usePluginState();
  const asyncActive = Cell.derivedAsync(async (get): Promise<ActiveOperation | null> => {
    for (const state of get(states)) {
      const match = (await get(state.operations))
        .filter(
          (item: DesktopMarketplaceOperation) =>
            item.integrationId === integrationId && ACTIVE_STATUSES.has(item.status),
        )
        .at(-1);
      if (match) return { device: state.device, operation: match };
    }
    return null;
  });
  return useDerivedSync(asyncActive);
}

function useSplitInstallState(entry: DesktopMarketplaceEntry) {
  const { listings, mcpConnect, selectedDevice } = usePluginState();
  const install = useListingInstall();
  const cancel = Cell.task(async (active: ActiveOperation) => {
    await cancelMarketplaceOperation(active.device, active.operation.id);
  });
  const rows = listings(entry);
  const activeOperation = useActiveOperation(entry.manifest.id);
  // The primary button always reflects the computer this page is viewing, so installing here
  // visibly settles into "Installed" while the caret menu still offers other computers.
  const currentRow = Cell.derived(
    () => rows.get().find((row) => row.device === selectedDevice.get()) ?? null,
  );
  const mcp = entry.manifest.runtime === "mcp";
  const verb = mcp ? "Connect" : "Install";
  const installedHere = Cell.derived(() => {
    const row = currentRow.get();
    return row !== null && row.installed && row.update === null;
  });
  const primary = Cell.derived(() => {
    const row = currentRow.get();
    if (row === null || !row.online || !row.ready) return null;
    if (row.installed && row.update === null) return null;
    return row;
  });
  const busy = Cell.derived(() => install.pending.get() || activeOperation.get() !== null);
  const cancellable = Cell.derived(() => {
    const status = activeOperation.get()?.operation.status;
    return status === "queued" || status === "running";
  });
  const workingLabel = Cell.derived(() => {
    const op = activeOperation.get()?.operation;
    const updating = currentRow.get()?.update != null;
    const action = mcp ? "Connecting" : updating ? "Updating" : "Installing";
    if (op && op.percent !== null) return `${action} ${op.percent}%`;
    return `${action}…`;
  });
  const label = Cell.derived(() => {
    const row = currentRow.get();
    if (row === null) return "Loading…";
    if (row.installed) return row.update ? "Update" : "Installed";
    if (!row.online) return "Offline";
    if (!row.ready) return "Loading…";
    return verb;
  });
  const error = Cell.derived(
    () => install.error.get()?.message ?? cancel.error.get()?.message ?? null,
  );
  const disabled = Cell.derived(() => primary.get() === null || busy.get());
  const title = Cell.derived(() => {
    const row = currentRow.get();
    if (row === null) return label.get();
    if (row.installed) {
      return row.update ? `Update on ${row.name}` : `Installed on ${row.name}`;
    }
    return primary.get() === null ? label.get() : `${verb} on ${row.name}`;
  });
  const menuDisabled = Cell.derived(() => rows.get().length === 0 || busy.get());

  const run = (row: DeviceListing | null) => {
    if (row === null || !row.online || !row.ready || busy.get()) return;
    if (row.installed && row.update === null) return;
    const target = row.entry ?? entry;
    if (target.manifest.runtime === "mcp") {
      mcpConnect.set({ entry: target, device: row.device });
      return;
    }
    const kind = row.installed ? "update" : "install";
    void install.runWith({
      device: row.device,
      entry: target,
      kind,
      popup: kind === "install" ? openAuthorizationPopup(target) : null,
    });
  };
  const onCancel = () => {
    const current = activeOperation.peek();
    if (current) void cancel.runWith(current);
  };

  return {
    rows,
    primary,
    verb,
    installedHere,
    busy,
    cancellable,
    cancelling: cancel.pending,
    workingLabel,
    label,
    error,
    disabled,
    title,
    menuDisabled,
    run,
    onCancel,
  };
}

/** A single split button reflects this computer's install state and offers other computers in its menu. */
export function MarketplaceSplitInstall(props: MarketplaceSplitInstallProps) {
  const { entry } = props;
  const state = useSplitInstallState(entry);
  const { multiple } = useDevices();
  // This computer leads, divided from the others, matching every other computer menu.
  const thisComputer = Cell.derived(() =>
    state.rows.get().filter((row) => row.device === LOCAL_DEVICE),
  );
  const otherComputers = Cell.derived(() => {
    const rest = state.rows.get().filter((row) => row.device !== LOCAL_DEVICE);
    return rest.length > 0 ? rest : null;
  });

  return (
    <div data-installed={state.installedHere} class={classes.splitInstall}>
      <button
        type="button"
        title={state.title}
        disabled={state.disabled}
        class={classes.splitPrimary}
        onClick={() => state.run(state.primary.get())}
      >
        {If(state.busy, { true: () => state.workingLabel, false: () => state.label })}
      </button>
      {If(state.cancellable, {
        true: () => (
          <button
            type="button"
            aria-label={`Cancel ${entry.manifest.name}`}
            title="Cancel"
            disabled={state.cancelling}
            class={classes.splitCancel}
            onClick={state.onCancel}
          >
            <Icon name="cancel" aria-hidden="true" />
          </button>
        ),
        // One computer has nothing else to offer, so it gets the plain button.
        false: () =>
          If(multiple, () => (
            <Menu align="end">
              <Menu.Trigger>
                <button
                  type="button"
                  aria-label={`${state.verb} on another computer`}
                  title="Choose a computer"
                  disabled={state.menuDisabled}
                  class={classes.splitCaret}
                >
                  <Icon name="caret" aria-hidden="true" />
                </button>
              </Menu.Trigger>
              <OptionsMenuContent
                aria-label={`${entry.manifest.name} on computers`}
                class={deviceClasses.menu}
              >
                {For(
                  thisComputer,
                  (row) => (
                    <InstallChoice
                      row={row}
                      verb={state.verb}
                      busy={state.busy}
                      onRun={state.run}
                    />
                  ),
                  { key: rowKey },
                )}
                {If(otherComputers, (rows) => (
                  <>
                    <OptionsMenuSeparator />
                    {For(
                      rows,
                      (row) => (
                        <InstallChoice
                          row={row}
                          verb={state.verb}
                          busy={state.busy}
                          onRun={state.run}
                        />
                      ),
                      { key: rowKey },
                    )}
                  </>
                ))}
              </OptionsMenuContent>
            </Menu>
          )),
      })}
      <ErrorToast error={state.error} />
    </div>
  );
}
