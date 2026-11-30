import { Cell, onSetup } from "retend";
import { Button, Icon } from "squire-ui";

import { ErrorToast } from "@/components/ui/ErrorToast";
import { copyToClipboard } from "@/platform/host";

import type { DevicesModel } from "./useDevices";

import classes from "./Devices.module.css";

const COPIED_MS = 1600;
const FAILED_MS = 2400;
const INSTALLER = "https://use-squire.com/install.sh";

interface CopyFieldProps {
  value: Cell<string>;
  label: string;
}

/** A read-only value beside a button that copies it. */
function CopyField(props: CopyFieldProps) {
  const { value, label } = props;
  const state = Cell.source<"idle" | "copied" | "failed">("idle");
  const missing = Cell.derived(() => value.get() === "");
  const icon = Cell.derived(() => (state.get() === "copied" ? "checkmark" : "copy"));
  const text = Cell.derived(() => {
    const current = state.get();
    if (current === "copied") return "Copied";
    return current === "failed" ? "Failed" : "Copy";
  });
  let timer: ReturnType<typeof setTimeout> | undefined;

  const copy = async () => {
    const ok = await copyToClipboard(value.get());
    const next: "copied" | "failed" = ok ? "copied" : "failed";
    state.set(next);
    clearTimeout(timer);
    timer = setTimeout(() => state.set("idle"), ok ? COPIED_MS : FAILED_MS);
  };

  onSetup(() => {
    return () => {
      clearTimeout(timer);
    };
  });

  return (
    <div class={classes.actionRow}>
      <code title={value} class={classes.copyValue}>
        {value}
      </code>
      <Button
        variant="outline"
        disabled={missing}
        aria-label={label}
        class={classes.action}
        onClick={copy}
      >
        <Icon name={icon} aria-hidden="true" class={classes.actionIcon} />
        {text}
      </Button>
    </div>
  );
}

interface PairingStringProps {
  model: DevicesModel;
}

/** The string another device pastes to be used from this one, and the same for a server. */
export function PairingString(props: PairingStringProps) {
  const { model } = props;
  const { pairingString: secret, invitationLeft, inviteError } = model;
  const validity = Cell.derived(() => {
    if (secret.get() === "") return "Getting a pairing string…";
    const minutes = Math.max(1, Math.round(invitationLeft.get() / 60_000));
    return `Works for about ${minutes} more minute${minutes === 1 ? "" : "s"}. Paste it before then.`;
  });
  // An environment variable, not an argument, so other accounts on the
  // server can't read the string from the process list.
  const command = Cell.derived(() => {
    const value = secret.get();
    return value === ""
      ? ""
      : `curl -fsSL ${INSTALLER} | SQUIRE_PAIR='${value}' SQUIRE_ALLOW_SSH=1 sh`;
  });

  return (
    <div class={classes.panel}>
      <p class={classes.step}>
        On the other device, choose Add device, then “Let a device use this one”, and paste:
      </p>
      <CopyField value={secret} label="Copy the pairing string" />
      <p aria-live="polite" class={classes.validity}>
        {validity}
      </p>
      <p class={classes.step}>
        For a Linux or Mac server, run this there instead. It installs Squire, pairs it and allows
        SSH from here.
      </p>
      <CopyField value={command} label="Copy the server command" />
      <ErrorToast error={inviteError} />
    </div>
  );
}
