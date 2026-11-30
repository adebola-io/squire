import { Cell, If } from "retend";
import { Button, Field, Icon, Input } from "squire-ui";

import { ErrorToast } from "@/components/ui/ErrorToast";

import type { DevicesModel } from "./useDevices";

import classes from "./Devices.module.css";

const FIELD_ID = "device-pairing-string";

interface PairDeviceProps {
  model: DevicesModel;
}

/** Accept a pairing string created on the device that will use this one. */
export function PairDevice(props: PairDeviceProps) {
  const { model } = props;
  const { pairText, pairTask, pairError, notice, pair } = model;
  const spinner = Cell.derived(() => pairTask.pending.get());
  const empty = Cell.derived(() => pairText.get().trim() === "");
  const invalid = Cell.derived(() => pairError.get() !== null);

  const submit = (event: SubmitEvent | undefined) => {
    if (!event) return;
    const value = pairText.get().trim();
    if (value === "" || pairTask.pending.get()) return;
    pair(value);
  };

  const type = (next: string) => {
    pairText.set(next);
    notice.set(null);
  };

  return (
    <Field id={FIELD_ID} invalid={invalid} class={classes.panel}>
      <Field.Label class={classes.step}>
        On the device that will use this one, choose Add device and copy its pairing string. Paste
        it here:
      </Field.Label>
      <form aria-busy={spinner} class={classes.actionRow} onSubmit--prevent={submit}>
        <Input
          type="text"
          spellcheck={false}
          placeholder="squire-pair-1:…"
          value={pairText}
          class={classes.field}
          onChange={type}
        />
        <Button
          type="submit"
          variant="outline"
          loading={spinner}
          disabled={empty}
          class={classes.action}
        >
          <Icon name="plus" aria-hidden="true" class={classes.actionIcon} />
          Pair
        </Button>
      </form>
      <ErrorToast error={pairError} />
      {If(notice, (message) => (
        <p role="status" class={classes.step}>
          {message}
        </p>
      ))}
    </Field>
  );
}
