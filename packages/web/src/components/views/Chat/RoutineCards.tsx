import { Cell, For } from "retend";
import { Icon } from "squire-ui";

import { AppLink } from "@/components/ui/AppLink";
import { LOCAL_DEVICE } from "@/platform/deviceScope";
import { useChat } from "@/scopes/ChatScope";
import { routinePath } from "@/scopes/RoutinesScope";

import type { Turn } from "./chatModel";

import classes from "./Chat.module.css";

/** Tool calls that answer with the routine as it now stands. */
const ROUTINE_TOOLS = new Set(["create_routine", "update_routine"]);

interface TurnRoutine {
  id: string;
  name: string;
  /** Trigger summary in words, e.g. "Every weekday at 09:00". */
  triggersSummary: string;
}

interface RoutineTrigger {
  summary?: string;
}

interface RoutineView {
  id?: string | number;
  name?: string;
  triggers?: RoutineTrigger[];
}

interface RoutineContent {
  routine?: RoutineView;
}

interface RoutineToolResult {
  structuredContent?: RoutineContent;
}

/**
 * Routines created or changed during a turn, one per routine in the order first touched, each
 * as its last successful call left it.
 */
function turnRoutines(turn: Turn): TurnRoutine[] {
  const routines = new Map<string, TurnRoutine>();
  for (const reply of turn.replies) {
    for (const call of reply.toolCalls ?? []) {
      if (!ROUTINE_TOOLS.has(call.tool) || call.status !== "completed") continue;
      const content = (call.result as RoutineToolResult | null)?.structuredContent;
      const routine = content?.routine;
      if (routine?.id === undefined) continue;
      const triggersSummary = (routine.triggers ?? [])
        .map((trigger) => trigger.summary)
        .filter((summary): summary is string => Boolean(summary))
        .join(", or ");
      const id = String(routine.id);
      routines.set(id, {
        id,
        name: routine.name ?? "Routine",
        triggersSummary: triggersSummary || "No trigger yet",
      });
    }
  }
  return [...routines.values()];
}

interface RoutineCardsProps {
  turn: Cell<Turn>;
  /** Cards wait for the turn's answer and arrive with it. */
  done: Cell<boolean>;
}

/**
 * One card per routine the agent created or changed in this turn (§7.4, Doop frame `YcNwnssZ9e`):
 * routine icon and name, trigger summary, and "Open routine". Shown once the turn has its answer.
 */
export function RoutineCards(props: RoutineCardsProps) {
  const { turn, done } = props;
  const { selected } = useChat();
  const device = selected.peek()?.device ?? LOCAL_DEVICE;
  const routines = Cell.derived(() => (done.get() ? turnRoutines(turn.get()) : []));

  return For(
    routines,
    (routine) => (
      <div class={classes.routineCard}>
        <Icon name="routine" aria-hidden="true" class={classes.routineCardIcon} />
        <div class={classes.routineCardText}>
          <p title={routine.name} class={classes.routineCardTitle}>
            {routine.name}
          </p>
          <p title={routine.triggersSummary} class={classes.routineCardSub}>
            {routine.triggersSummary}
          </p>
        </div>
        <AppLink
          href={routinePath(routine.id, device)}
          title="Open routine"
          class={classes.routineCardOpen}
        >
          <span>Open routine</span>
          <Icon name="arrow" aria-hidden="true" />
        </AppLink>
      </div>
    ),
    { key: "id" },
  );
}
