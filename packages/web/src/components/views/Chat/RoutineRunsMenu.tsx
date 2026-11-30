import { Popover } from "innate-ui";
import { Cell, For, If } from "retend";
import { Icon } from "squire-ui";

import { listConversationRuns } from "@/platform/desktopClient";
import type { ConversationRun } from "@/platform/desktopEvents";
import { useChat } from "@/scopes/ChatScope";
import { formatDateRelative } from "@/utils/date";

import classes from "./Chat.module.css";

function outcomeLabel(run: ConversationRun): string {
  if (run.outcome === null) return "Running";
  if (run.outcome === "finished") return "Finished";
  if (run.outcome === "failed") return "Failed";
  return "Stopped";
}

function outcomeTone(run: ConversationRun): "running" | "finished" | "failed" | "stopped" {
  return run.outcome ?? "running";
}

function scrollToWakeMessage(wakeMessageId: string | null) {
  if (!wakeMessageId) return;
  const target = document.querySelector(`[data-message-id="${CSS.escape(wakeMessageId)}"]`);
  if (target instanceof HTMLElement) {
    target.scrollIntoView({ behavior: "smooth", block: "start" });
  }
}

interface RoutineRunListProps {
  runs: Cell<ConversationRun[]>;
  onSelect: () => void;
}

function RoutineRunList(props: RoutineRunListProps) {
  const { runs, onSelect } = props;
  return (
    <ul class={classes.routineRunsList}>
      {For(
        runs,
        (run) => {
          const handleSelect = () => {
            onSelect();
            scrollToWakeMessage(run.wakeMessageId);
          };
          return (
            <li>
              <button
                type="button"
                disabled={run.wakeMessageId === null}
                class={classes.routineRunItem}
                onClick={handleSelect}
              >
                <span class={classes.routineRunMain}>
                  <span title={run.whatFired} class={classes.routineRunFired}>
                    {run.whatFired}
                  </span>
                  <time dateTime={run.startedAt} class={classes.routineRunTime}>
                    {formatDateRelative(run.startedAt)}
                  </time>
                </span>
                <span data-outcome={outcomeTone(run)} class={classes.routineRunOutcome}>
                  {outcomeLabel(run)}
                </span>
              </button>
            </li>
          );
        },
        { key: "id" },
      )}
    </ul>
  );
}

/** An ongoing routine's runs, newest first; choosing one scrolls to its bubble. */
export function RoutineRunsMenu() {
  const { selected } = useChat();
  const runsOpen = Cell.source(false);
  const runs = Cell.source<ConversationRun[]>([]);
  const runsError = Cell.source<string | null>(null);

  const loadRuns = Cell.task(async () => {
    const current = selected.peek();
    if (!current) return;
    runsError.set(null);
    try {
      const loaded = await listConversationRuns(current.device, current.id, 50);
      runs.set(loaded);
    } catch (error) {
      runsError.set(error instanceof Error ? error.message : "Could not load runs");
    }
  });

  const hasNoRuns = Cell.derived(() => runs.get().length === 0);

  const handleRunsOpenChange = (next: boolean) => {
    runsOpen.set(next);
    if (next) void loadRuns.runWith(null);
  };

  return (
    <Popover open={runsOpen} side="bottom" align="end" onOpenChange={handleRunsOpenChange}>
      <Popover.Trigger>
        <button
          type="button"
          aria-label="Runs"
          aria-controls="routine-conversation-runs"
          class={classes.paneBarAction}
        >
          <span>Runs</span>
          <Icon name="caret" aria-hidden="true" class={classes.routineRunsChevron} />
        </button>
      </Popover.Trigger>
      <Popover.Content
        id="routine-conversation-runs"
        aria-label="Routine runs"
        showArrow={false}
        class={classes.routineRunsPopover}
      >
        {() => (
          <div class={classes.routineRunsBody}>
            {If(loadRuns.pending, {
              true: () => <p class={classes.routineRunsEmpty}>Loading runs…</p>,
              false: () =>
                If(runsError, {
                  true: (message) => (
                    <p role="alert" class={classes.routineRunsError}>
                      {message}
                    </p>
                  ),
                  false: () =>
                    If(hasNoRuns, {
                      true: () => <p class={classes.routineRunsEmpty}>No runs recorded yet.</p>,
                      false: () => (
                        <RoutineRunList runs={runs} onSelect={() => runsOpen.set(false)} />
                      ),
                    }),
                }),
            })}
          </div>
        )}
      </Popover.Content>
    </Popover>
  );
}
