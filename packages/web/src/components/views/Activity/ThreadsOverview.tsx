import { Cell, If, onSetup, type AsyncCell } from "retend";
import { Icon } from "squire-ui";

import { BrowserResource } from "@/components/browser/BrowserResource";
import { RemoteMark } from "@/components/ui/Device/RemoteMark";
import type { DeviceId } from "@/platform/deviceScope";
import type { Thread } from "@/scopes/ActivityScope";
import { useDevicePresence } from "@/scopes/BrowserPresenceScope";

import { ClientIcon } from "./ClientName";
import { ThreadActions } from "./ThreadActions";
import { ToolCalls } from "./ToolCalls";

import classes from "./Activity.module.css";

interface ThreadOverviewProps {
  thread: AsyncCell<Thread>;
  clock: Cell<number>;
  browserCounts: Cell<Map<string, number>>;
  onDeleteRequest: (thread: Thread) => void;
  onExpandedChange: (open: boolean) => Promise<void>;
}

function updatedTime(value: string) {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) {
    return "unknown time";
  }
  const today = new Date();
  const time = date.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
  if (date.toDateString() === today.toDateString()) {
    return `Today, ${time}`;
  }
  const yesterday = new Date(today);
  yesterday.setDate(yesterday.getDate() - 1);
  if (date.toDateString() === yesterday.toDateString()) {
    return `Yesterday, ${time}`;
  }
  return `${date.toLocaleDateString(undefined, { month: "short", day: "numeric" })}, ${time}`;
}

interface ThreadBrowserAttachmentProps {
  id: string;
  device: DeviceId;
  counts: Cell<Map<string, number>>;
}

/** A listed thread's browser tabs, followed on the computer the thread lives on. */
function ThreadBrowserAttachment(props: ThreadBrowserAttachmentProps) {
  const { id, device, counts } = props;
  const { watch } = useDevicePresence();
  const on = Cell.source(device);
  const open = Cell.source(false);
  const count = Cell.derived(() => counts.get().get(`${device}/${id}`) ?? 0);
  const hasBrowser = Cell.derived(() => count.get() > 0 || open.get());
  onSetup(() => watch(Cell.source([device])));
  return If(hasBrowser, () => (
    <BrowserResource
      kind="thread"
      id={id}
      variant="thread"
      device={on}
      onOpenChange={(next) => open.set(next)}
    />
  ));
}

export function ThreadsOverview(props: ThreadOverviewProps) {
  const { thread, clock, browserCounts, onDeleteRequest, onExpandedChange } = props;
  const disclosure = Cell.source<"unopened" | "closed" | "open">("unopened");
  const open = Cell.derived(() => disclosure.get() === "open");
  const openedOnce = Cell.derived(() => disclosure.get() !== "unopened");
  const view = Cell.derivedAsync(async (get) => {
    const t = await get(thread);
    return {
      device: t.device,
      id: t.id,
      title: t.title,
      client: t.client,
      lastActivityAt: t.lastActivityAt,
      time: updatedTime(t.lastActivityAt),
      entryCount: t.entryCount,
    };
  });
  const device = Cell.derivedAsync(async (get) => (await get(view)).device);
  const id = Cell.derivedAsync(async (get) => (await get(view)).id);
  const title = Cell.derivedAsync(async (get) => (await get(view)).title);
  const client = Cell.derivedAsync(async (get) => (await get(view)).client);
  const date = Cell.derivedAsync(async (get) => (await get(view)).lastActivityAt);
  const time = Cell.derivedAsync(async (get) => (await get(view)).time);
  const entryCount = Cell.derivedAsync(async (get) => (await get(view)).entryCount);
  const working = Cell.derivedAsync(async (get) => {
    const until = (await get(thread)).workingUntil;
    return until !== null && until > get(clock);
  });
  const toggle = async () => {
    const next = disclosure.get() !== "open";
    await onExpandedChange(next);
    disclosure.set(next ? "open" : "closed");
  };
  onSetup(() => () => {
    if (disclosure.get() === "open") void onExpandedChange(false);
  });

  return (
    <li class={classes.threadItem}>
      <button type="button" aria-expanded={open} class={classes.threadButton} onClick={toggle}>
        <Icon name="caret" data-open={open} aria-hidden="true" class={classes.threadCaret} />
        <span class={classes.threadText}>
          <span class={classes.threadHeading}>
            <span title={title} class={classes.threadTitle}>
              {title}
            </span>
            {If(device, (on) => (
              <RemoteMark device={on} />
            ))}
            <span
              data-working={working}
              role="img"
              aria-label="Likely working, based on recent tool calls"
              title="Likely working · Based on recent tool calls"
              class={classes.threadWorkingSlot}
            />
          </span>
          <span class={classes.threadMetadata}>
            <span class={classes.threadClient}>
              {If(client, (name) => (
                <ClientIcon name={name} class={classes.threadClientIcon} />
              ))}
              <span>{client}</span>
            </span>
            <span aria-hidden="true">·</span>
            <time {...{ datetime: date }} title={date}>
              {time}
            </time>
            <span aria-hidden="true">·</span>
            <span>
              {entryCount} {If(entryCount, (count) => (count === 1 ? "tool call" : "tool calls"))}
            </span>
          </span>
        </span>
      </button>
      <div class={classes.threadEnd}>
        {If(id, (threadId) =>
          If(device, (on) => (
            <ThreadBrowserAttachment id={threadId} device={on} counts={browserCounts} />
          )),
        )}
        <ThreadActions
          title={title}
          onDelete={() => {
            void thread.get().then(onDeleteRequest, () => {});
          }}
        />
      </div>
      <div data-open={open} class={classes.threadDisclosure}>
        <div class={classes.threadDisclosureInner}>
          {If(openedOnce, () =>
            If(id, (threadId) =>
              If(device, (on) => <ToolCalls open={open} threadId={threadId} device={on} />),
            ),
          )}
        </div>
      </div>
    </li>
  );
}
