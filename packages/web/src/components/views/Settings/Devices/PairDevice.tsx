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
  const pending = Cell.derived(() => pairTask.pending.get());
  const empty = Cell.derived(() => pairText.get().trim() === "");
  const invalid = Cell.derived(() => pairError.get() !== null);
  // The link turns into a spinner in place, so the button keeps its size while pairing.
  const icon = Cell.derived(() => (pending.get() ? "spinner" : "link"));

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
        Paste the pairing string from the other device:
      </Field.Label>
      <form aria-busy={pending} class={classes.actionRow} onSubmit--prevent={submit}>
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
          disabled={empty}
          title="Pair"
          aria-label="Pair"
          class={classes.action}
        >
          <Icon
            name={icon}
            aria-hidden="true"
            data-spinning={pending}
            class={[classes.actionIcon, classes.triggerIcon]}
          />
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
