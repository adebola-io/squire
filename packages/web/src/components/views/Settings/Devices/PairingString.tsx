import { Cell, onSetup } from "retend";
import { Button, Icon } from "squire-ui";

import { ErrorToast } from "@/components/ui/ErrorToast";
import { copyToClipboard } from "@/platform/host";

import type { DevicesModel } from "./useDevices";

import classes from "./Devices.module.css";

const COPIED_MS = 1600;
const FAILED_MS = 2400;
const INSTALLER = "https://use-squire.com/install.sh";

type CopyState = "idle" | "copied" | "failed";

const COPY_ICON = { idle: "copy", copied: "checkmark", failed: "alert" } as const;
const COPY_TITLE = { idle: "Copy", copied: "Copied", failed: "Couldn't copy" } as const;

interface CopyFieldProps {
  value: Cell<string>;
  label: string;
}

/** A read-only value beside an icon button that copies it; the icon confirms the copy. */
function CopyField(props: CopyFieldProps) {
  const { value, label } = props;
  const state = Cell.source<CopyState>("idle");
  const missing = Cell.derived(() => value.get() === "");
  const icon = Cell.derived(() => COPY_ICON[state.get()]);
  const title = Cell.derived(() => COPY_TITLE[state.get()]);
  // The icon alone confirms a copy on screen; say it for assistive tech too.
  const announcement = Cell.derived(() => (state.get() === "idle" ? "" : title.get()));
  let timer: ReturnType<typeof setTimeout> | undefined;

  const copy = async () => {
    const ok = await copyToClipboard(value.get());
    state.set(ok ? "copied" : "failed");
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
        title={title}
        aria-label={label}
        class={classes.action}
        onClick={copy}
      >
        <Icon name={icon} aria-hidden="true" class={classes.actionIcon} />
      </Button>
      <span role="status" class={classes.srOnly}>
        {announcement}
      </span>
    </div>
  );
}

interface PairingStringProps {
  model: DevicesModel;
}

/** The string another device pastes to be used from this one, and the same for a server. */
export function PairingString(props: PairingStringProps) {
  const { model } = props;
  const { pairingString: secret, inviteError } = model;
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
      <p class={classes.step}>Paste on the other device, under “Let a device use this one”:</p>
      <CopyField value={secret} label="Copy the pairing string" />
      <p class={classes.step}>Or run on a Linux or Mac server. It also allows SSH from here:</p>
      <CopyField value={command} label="Copy the server command" />
      <ErrorToast error={inviteError} />
    </div>
  );
}
