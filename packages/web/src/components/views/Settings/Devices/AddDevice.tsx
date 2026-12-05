import { Cell, If, Switch } from "retend";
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

/**
 * Both ends of a pairing, in one dialog: the string to give, or the string to paste. The
 * pairing string is fetched before the dialog opens, with the button's + turned into a
 * spinner meanwhile, so the dialog opens complete instead of filling in after it appears.
 */
export function AddDevice(props: AddDeviceProps) {
  const { model } = props;
  const { pairTask, notice, showing, prepare } = model;
  const open = Cell.source(false);
  const preparing = Cell.source(false);
  const direction = Cell.source<Direction>("use");
  const dialogId = `add-device-${crypto.randomUUID()}`;
  const triggerIcon = Cell.derived(() => (preparing.get() ? "spinner" : "plus"));

  const start = async () => {
    if (preparing.get() || open.get()) return;
    const work = prepare();
    if (work !== null) {
      preparing.set(true);
      // A failure still opens the dialog: it shows the error, and pasting a string still works.
      await work;
    }
    Cell.batch(() => {
      preparing.set(false);
      open.set(true);
    });
  };
  const close = () => {
    open.set(false);
  };
  const handleOpenChange = (next: boolean) => {
    if (next) {
      void start();
      return;
    }
    close();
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
    <Dialog id={dialogId} open={open} onOpenChange={handleOpenChange}>
      <Dialog.Trigger>
        <Button class={pageClasses.primaryButton}>
          <Icon
            name={triggerIcon}
            aria-hidden="true"
            data-spinning={preparing}
            class={classes.triggerIcon}
          />
          Add device
        </Button>
      </Dialog.Trigger>
      <Dialog.Content size="larger" ariaLabel="Add device" class={pageClasses.dialog}>
        {/* Built on each open: what the dialog held is torn down when it closes. */}
        {If(open, () => (
          <>
            <header class={pageClasses.dialogHeading}>
              <Dialog.Title>Add a device</Dialog.Title>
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
              <Tabs
                value={direction}
                tabs={DIRECTIONS}
                label="Pairing direction"
                onChange={choose}
              />
              {Switch(direction, {
                use: () => <PairingString model={model} />,
                allow: () => <PairDevice model={model} />,
              })}
            </div>
          </>
        ))}
      </Dialog.Content>
    </Dialog>
  );
}
