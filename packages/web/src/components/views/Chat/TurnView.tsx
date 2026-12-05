import { Cell, For, If, onSetup, type SourceCell } from "retend";

import { useChat } from "@/scopes/ChatScope";

import { messageRowKey, type Turn } from "./chatModel";
import { FinishedJobsNotice } from "./FinishedJobsNotice";
import { InlineConnectionCard } from "./InlineConnectionCard";
import { QueuedFollowUps } from "./QueuedFollowUps";
import { ReplyActions } from "./ReplyActions";
import { ReplyBody, ReplyHeader } from "./ReplyParts";
import { useReplyState } from "./replyState";
import { RoutineCards } from "./RoutineCards";
import { RoutineWakeBubble } from "./RoutineWakeBubble";
import { UserMessage } from "./UserMessage";
import { InlineWork } from "./WorkLog";
import { useInlineWorkState } from "./workLogState";

import classes from "./Chat.module.css";

interface TurnViewProps {
  turns: Cell<Turn[]>;
  index: Cell<number>;
  /** Initial turn used while the row is being removed. */
  initial: Turn;
  /** Whether this turn should run its entry animation. */
  entering: boolean;
  /** Whether compaction has replaced this turn with part of a summary. */
  archived: Cell<boolean>;
  /** Whether this turn holds the room its reply will grow into (see `Transcript`). */
  reserved: Cell<boolean>;
}

/**
 * Key subtrees to preserve DOM and scroll position when visible data is unchanged. All inputs
 * are synchronous.
 */
export function TurnView(props: TurnViewProps) {
  const { turns, index, initial, entering, archived, reserved } = props;
  const { snapshot, live } = useChat();
  // Use the initial turn while a shrinking list updates before `For` unmounts this row.
  const turn = Cell.derived(() => {
    return turns.get()[index.get()] ?? initial;
  });
  const isLast = Cell.derived(() => {
    return index.get() === turns.get().length - 1;
  });
  const users = useTurnUsers(turn);
  // Show queued follow-ups only on the active turn, at the position where they will be sent.
  const queued = Cell.derived(() => {
    const current = snapshot.get();
    return current !== null && isLast.get() ? current.queued : [];
  });
  // A follow-up that joins the active run ends this turn's work and starts the next turn.
  const joinedFollowUp = Cell.derived(() => {
    const next = turns.get()[index.get() + 1];
    const first = next?.users[0];
    return first !== undefined && first.joinedRun === true ? first.createdAt : null;
  });
  // Create reply state immediately for the active turn, before model output arrives. Retain
  // stopped and error states after execution ends.
  const replySlots = Cell.derived(() => {
    const current = turn.get();
    if (current.replies.length > 0) {
      return [{ id: current.id }];
    }
    if (!isLast.get()) {
      return [];
    }
    const currentLive = live.get();
    if (currentLive?.kind === "compacting") {
      return [];
    }
    const status = snapshot.get()?.conversation.executionStatus;
    const started = status !== undefined && status !== "idle";
    if (started || currentLive !== null) {
      return [{ id: current.id }];
    }
    return [];
  });

  return (
    <li
      data-turn-id={initial.id}
      data-entering={entering}
      data-archived={archived}
      data-reserve={reserved}
      class={classes.turn}
    >
      {/* Render the user messages that open this turn, plus routine/job bubbles on the left. */}
      <div class={classes.userGroup}>
        <RoutineWakeBubble turn={turn} />
        <FinishedJobsNotice turn={turn} />
        {For(
          users,
          ({ current }) => {
            return <UserMessage message={current} />;
          },
          { key: "id" },
        )}
      </div>
      {For(
        replySlots,
        () => {
          return (
            <AssistantReply
              turn={turn}
              isLast={isLast}
              joinedFollowUp={joinedFollowUp}
              entering={entering}
            />
          );
        },
        { key: "id" },
      )}
      {/* Place queued messages after the assistant reply and before the next turn. */}
      <QueuedFollowUps queued={queued} />
    </li>
  );
}

interface AssistantReplyProps {
  turn: Cell<Turn>;
  isLast: Cell<boolean>;
  /** Timestamp of the follow-up that continued this run, if any. */
  joinedFollowUp: Cell<string | null>;
  entering: boolean;
}

/** Work status, execution log, reply body, and its actions. */
function AssistantReply(props: AssistantReplyProps) {
  const { turn, isLast, joinedFollowUp, entering } = props;
  const { authWaits, activeDevice, cancelAuthWait } = useChat();
  const reply = useReplyState(turn, isLast, entering, joinedFollowUp);
  const work = useInlineWorkState(turn, isLast);
  // Keep the log open until the completed Markdown is prepared, so the exit and reveal
  // share one start point. An explicit disclosure choice takes precedence.
  const manualOpen = Cell.source<boolean | null>(null);
  const wasAutoOpen = Cell.source(isLast.get() && reply.phase.get() === "working");
  const visibleAuthWaits = Cell.derived(() => (isLast.get() ? authWaits.get() : []));
  const open = Cell.derived(
    () =>
      manualOpen.get() ??
      (isLast.get() &&
        (reply.phase.get() === "working" ||
          (reply.phase.get() === "done" && reply.bodyPanes.get().length === 0))),
  );
  const reveal = Cell.derived(() => reply.bodyPanes.get()[0]?.reveal === true);
  const handoff = Cell.derived(
    () => reveal.get() && wasAutoOpen.get() && work.hasWork.get() && manualOpen.get() === null,
  );
  // Stopped and unanswered replies render only their status.
  const empty = Cell.derived(() => {
    return reply.phase.get() === "stopped" || reply.phase.get() === "unanswered";
  });
  const answered = Cell.derived(() => reply.phase.get() === "done");
  const toggleWork = () => manualOpen.set(!open.get());
  open.listen((expanded) => {
    if (expanded && manualOpen.get() === null) wasAutoOpen.set(true);
  });

  return (
    <article data-reveal={reveal} data-handoff={handoff} class={classes.reply}>
      <div class={classes.workSection}>
        <ReplyHeader
          phase={reply.phase}
          reply={reply}
          hasWork={work.hasWork}
          open={open}
          onToggle={toggleWork}
        />
        {If(work.hasWork, () => (
          <InlineWork work={work} open={open} />
        ))}
        {For(
          visibleAuthWaits,
          (prompt) => (
            <InlineConnectionCard
              prompt={prompt}
              device={activeDevice}
              onCancel={() => void cancelAuthWait(prompt.pluginId)}
            />
          ),
          { key: "pluginId" },
        )}
      </div>
      <div data-empty={empty} class={classes.assistantContent}>
        {For(
          reply.bodyPanes,
          (pane) => {
            return <ReplyBody pane={pane} reply={reply} />;
          },
          { key: "key" },
        )}
      </div>
      <RoutineCards turn={turn} done={answered} />
      <div class={classes.messageActions}>
        {For(
          reply.actionPanes,
          (pane) => {
            return <ReplyActions pane={pane} />;
          },
          { key: "key" },
        )}
      </div>
    </article>
  );
}

function useTurnUsers(turn: Cell<Turn>) {
  type TurnUser = Turn["users"][number];
  type TurnUserRow = { id: string; current: SourceCell<TurnUser> };
  const currentById = new Map<string, SourceCell<TurnUser>>();
  const users = Cell.source<TurnUserRow[]>([]);
  const sync = () => {
    // Automated wake prompts (task runs, finished jobs) anchor their turn without a user bubble.
    const messages = turn
      .peek()
      .users.filter((message) => !message.routineWake && message.finishedJobs.length === 0);
    const active = new Set<string>();
    const rows = messages.map((message) => {
      const rowKey = messageRowKey(message);
      active.add(rowKey);
      let current = currentById.get(rowKey);
      if (!current) {
        current = Cell.source(message);
        currentById.set(rowKey, current);
      } else if (current.peek() !== message) {
        current.set(message);
      }
      return { id: rowKey, current };
    });
    for (const id of currentById.keys()) {
      if (!active.has(id)) currentById.delete(id);
    }
    const previous = users.peek();
    const orderChanged =
      previous.length !== rows.length || rows.some((row, index) => previous[index]?.id !== row.id);
    if (orderChanged) {
      users.set(rows);
    }
  };
  sync();
  onSetup(() => turn.runAndListen(sync));
  return users;
}
