import { Popover } from "innate-ui";
import { Cell, For, If } from "retend";
import { Icon } from "squire-ui";

import type { ConversationJob } from "@/platform/desktopEvents";
import { useChat } from "@/scopes/ChatScope";
import { useVisibleClock } from "@/utils/hooks";

import { actionPluginIdFromName, formatDuration } from "./chatModel";
import { ChatToolIcon } from "./ChatToolIcon";

import classes from "./Chat.module.css";

/** Keep conversation-owned jobs visible without taking over the composer until expanded. */
export function BackgroundJobs() {
  const { selectedKey, switching, snapshot, cancelJob } = useChat();
  const expanded = Cell.source(false);
  const cancellations = new Map<string, ReturnType<typeof createCancellation>>();
  const cancellationFor = (id: string) => {
    let task = cancellations.get(id);
    if (!task) {
      task = createCancellation(cancelJob, id);
      cancellations.set(id, task);
    }
    return task;
  };
  const jobs = Cell.derived(() => {
    const current = snapshot.get();
    // While another conversation loads, the snapshot still belongs to the previous one.
    if (current === null || switching.get()) return [];
    return current.jobs.filter((job) => job.state === "running");
  });
  const visible = Cell.derived(() => jobs.get().length > 0);
  const count = Cell.derived(() => jobs.get().length);
  const preview = Cell.derived(() => jobs.get().slice(0, 3));
  const summary = Cell.derived(() => {
    const amount = count.get();
    return `Background jobs, ${amount} running. ${expanded.get() ? "Collapse" : "Expand"}`;
  });

  // Each new group of jobs starts collapsed, including after switching conversations.
  selectedKey.listen(() => {
    expanded.set(false);
    cancellations.clear();
  });
  jobs.listen((current) => {
    const active = new Set(current.map((job) => job.id));
    for (const id of cancellations.keys()) if (!active.has(id)) cancellations.delete(id);
  });
  visible.listen((hasJobs) => {
    if (!hasJobs) expanded.set(false);
  });

  return If(visible, () => (
    <div class={classes.backgroundJobs}>
      <Popover open={expanded} side="top" align="start" onOpenChange={(next) => expanded.set(next)}>
        <Popover.Trigger>
          <button
            type="button"
            aria-label={summary}
            aria-controls="chat-background-jobs"
            class={classes.backgroundJobTrigger}
          >
            <Icon name="clock" aria-hidden="true" class={classes.backgroundJobClock} />
            <span class={classes.backgroundJobTriggerLabel}>Background jobs</span>
            <span aria-hidden="true" class={classes.backgroundJobAvatars}>
              {For(
                preview,
                (job) => (
                  <BackgroundJobAvatar job={job} />
                ),
                { key: "id" },
              )}
            </span>
            <span class={classes.backgroundJobCount}>{count}</span>
            <Icon name="caret" aria-hidden="true" class={classes.backgroundJobCaret} />
          </button>
        </Popover.Trigger>
        <Popover.Content
          id="chat-background-jobs"
          aria-label="Background jobs"
          autoFocus={false}
          showArrow={false}
          class={classes.backgroundJobsPanel}
        >
          {() => (
            <ul class={classes.backgroundJobList}>
              {For(
                jobs,
                (job) => (
                  <BackgroundJobRow job={job} cancel={cancellationFor(job.id)} />
                ),
                { key: "id" },
              )}
            </ul>
          )}
        </Popover.Content>
      </Popover>
    </div>
  ));
}

interface BackgroundJobProps {
  job: ConversationJob;
}

function BackgroundJobAvatar(props: BackgroundJobProps) {
  const { job } = props;
  const plugin = job.pluginId ?? actionPluginIdFromName(job.action);
  const icon = job.action === "shell" ? "shell" : "plugin";
  return (
    <span title={job.label} class={classes.backgroundJobAvatar}>
      <ChatToolIcon name={icon} pluginId={plugin} />
    </span>
  );
}

function createCancellation(cancelJob: (id: string) => Promise<void>, id: string) {
  return Cell.task(async () => {
    await cancelJob(id);
  });
}

interface BackgroundJobRowProps extends BackgroundJobProps {
  cancel: ReturnType<typeof createCancellation>;
}

/** Cancellation state survives closing and reopening the popover. */
function BackgroundJobRow(props: BackgroundJobRowProps) {
  const { job, cancel } = props;
  const clock = useVisibleClock(1_000);
  const status = Cell.derived(() => {
    if (cancel.pending.get()) return "Cancelling…";
    const failure = cancel.error.get();
    if (failure !== null) return `Couldn't cancel: ${failure.message}`;
    return `Running for ${formatDuration(clock.get().getTime() - Date.parse(job.startedAt))}`;
  });
  const cancelling = Cell.derived(() => cancel.pending.get());
  const plugin = job.pluginId ?? actionPluginIdFromName(job.action);
  const icon = job.action === "shell" ? "shell" : "plugin";

  return (
    <li class={classes.backgroundJob}>
      <span aria-hidden="true" class={classes.backgroundJobRowIcon}>
        <ChatToolIcon name={icon} pluginId={plugin} />
      </span>
      <span class={classes.backgroundJobMain}>
        <span title={job.action} class={classes.backgroundJobLabel}>
          {job.label}
        </span>
      </span>
      <span title={status} class={classes.backgroundJobTime}>
        {status}
      </span>
      <button
        type="button"
        disabled={cancelling}
        aria-label={`Stop background job: ${job.label}`}
        title={`Stop ${job.label}`}
        class={classes.backgroundJobStop}
        onClick={() => void cancel.runWith(null)}
      >
        <Icon name="stop" aria-hidden="true" />
      </button>
    </li>
  );
}
