import { Cell, Switch } from "retend";
import { Button, Dialog, Icon, Tabs, type TabOption } from "squire-ui";

import { PairDevice } from "./PairDevice";
import { PairingString } from "./PairingString";
import type { DevicesModel } from "./useDevices";

import pageClasses from "../Providers.module.css";
import classes from "./Devices.module.css";

type Direction = "use" | "allow";

const DIRECTIONS: TabOption<Direction>[] = [
  { value: "use", label: "Use another device" },
  { value: "allow", label: "Let a device use this one" },
];

interface AddDeviceProps {
  model: DevicesModel;
}

/** Both ends of a pairing, in one dialog: the string to give, or the string to paste. */
export function AddDevice(props: AddDeviceProps) {
  const { model } = props;
  const { pairTask, notice, showing } = model;
  const open = Cell.source(false);
  const direction = Cell.source<Direction>("use");
  const dialogId = `add-device-${crypto.randomUUID()}`;

  const close = () => {
    open.set(false);
  };
  const choose = (next: Direction) => {
    direction.set(next);
  };

  open.listen((next) => {
    showing.set(next);
  });

  // A pasted string that pairs closes the dialog; the device then appears in the list.
  pairTask.pending.listen((pending) => {
    if (!pending && pairTask.error.get() === null && notice.get() === null) {
      open.set(false);
    }
  });

  return (
    <Dialog
      id={dialogId}
      open={open}
      onOpenChange={(next) => {
        open.set(next);
      }}
    >
      <Dialog.Trigger>
        <Button class={pageClasses.primaryButton}>
          <Icon name="plus" aria-hidden="true" />
          Add device
        </Button>
      </Dialog.Trigger>
      <Dialog.Content size="larger" ariaLabel="Add device" class={pageClasses.dialog}>
        <header class={pageClasses.dialogHeading}>
          <div>
            <Dialog.Title>Add a device</Dialog.Title>
            <Dialog.Description>
              Pair two devices once; they stay paired after that.
            </Dialog.Description>
          </div>
          <button
            type="button"
            title="Close"
            aria-label="Close"
            class={pageClasses.iconButton}
            onClick={close}
          >
            <Icon name="cancel" aria-hidden="true" />
          </button>
        </header>
        <div class={classes.dialogBody}>
          <Tabs value={direction} tabs={DIRECTIONS} label="Pairing direction" onChange={choose} />
          {Switch(direction, {
            use: () => <PairingString model={model} />,
            allow: () => <PairDevice model={model} />,
          })}
        </div>
      </Dialog.Content>
    </Dialog>
  );
}
