import { Cell, If } from "retend";
import { Button } from "squire-ui";

import { DeviceIcon } from "@/components/ui/DeviceIcon/DeviceIcon";
import { useChat } from "@/scopes/ChatScope";
import { useDevices } from "@/scopes/DevicesScope";

import classes from "./Chat.module.css";

const RELATIVE = new Intl.RelativeTimeFormat(undefined, { numeric: "auto" });

/** "just now", "12 minutes ago", "yesterday": how long since `at`, to the nearest unit. */
function since(at: number, now: number): string {
  const minutes = Math.round((now - at) / 60_000);
  if (minutes < 1) return "just now";
  if (minutes < 60) return RELATIVE.format(-minutes, "minute");
  const hours = Math.round(minutes / 60);
  if (hours < 24) return RELATIVE.format(-hours, "hour");
  return RELATIVE.format(-Math.round(hours / 24), "day");
}

/**
 * A conversation whose computer cannot be reached: which computer, when it was last reached, and a
 * way to try again or start elsewhere. The composer stays disabled meanwhile.
 */
export function ConversationOffline() {
  const { summary, selected, indexedDevices, clock, retryOffline, startNew } = useChat();
  const { choices } = useDevices();
  const trying = Cell.source(false);
  const device = Cell.derived(() => summary.get()?.device ?? selected.get()?.device ?? null);
  const choice = Cell.derived(() => choices.get().find((item) => item.id === device.get()) ?? null);
  const name = Cell.derived(() => choice.get()?.name ?? "its computer");
  const title = Cell.derived(() => `${name.get()} is offline`);
  const reached = Cell.derived(() => {
    const at = indexedDevices.get().find((item) => item.id === device.get())?.syncedAt ?? null;
    return at === null ? null : `Last reached ${since(at, clock.get().getTime())}`;
  });
  const tryLabel = Cell.derived(() => (trying.get() ? "Trying…" : "Try again"));
  const tryAgain = async () => {
    if (trying.get()) return;
    trying.set(true);
    try {
      await retryOffline();
    } finally {
      trying.set(false);
    }
  };

  return (
    <section class={[classes.conversationContent, classes.offlineChat]}>
      <div role="status" class={classes.offlineCard}>
        <span aria-hidden="true" class={classes.offlineMark}>
          {If(choice, {
            true: (computer) => <DeviceIcon kind={computer.kind} />,
            false: () => <DeviceIcon kind={null} />,
          })}
        </span>
        <h2 class={classes.offlineTitle}>{title}</h2>
        {If(reached, (line) => (
          <p class={classes.offlineMeta}>{line}</p>
        ))}
        <div class={classes.offlineActions}>
          <Button type="button" disabled={trying} onClick={tryAgain}>
            {tryLabel}
          </Button>
          <Button type="button" variant="outline" onClick={startNew}>
            New chat
          </Button>
        </div>
      </div>
    </section>
  );
}
