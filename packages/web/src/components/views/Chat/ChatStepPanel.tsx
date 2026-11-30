import { Cell, For, If } from "retend";

import { type PanelContent, preparedPanel } from "@/components/ui/RightPanel/RightPanel";
import { getConversationCall, type ToolCallPayload } from "@/platform/desktopClient";
import type { ToolCallStatus } from "@/platform/desktopEvents";
import { refKey, type ConversationRef } from "@/platform/deviceScope";
import { useChat } from "@/scopes/ChatScope";

import { type LogStep, toTurns, workSteps } from "./chatModel";
import { ChatToolIcon } from "./ChatToolIcon";
import { Markdown } from "./Markdown";
import { ToolPayload } from "./WorkLogParts";

import activityClasses from "../Activity/Activity.module.css";
import classes from "./WorkLog.module.css";

/** Select execution steps via the pane's step state (URL-synced in single mode, pane-local in split mode). */
export function useWorkStepPanel() {
  const { selected, snapshot, selectedStep, setSelectedStep } = useChat();
  const content = Cell.derived((): PanelContent | null => {
    const ref = selected.get();
    const stepId = selectedStep.get();
    if (ref === null || stepId === null) return null;
    return preparedPanel(
      `${refKey(ref)}:${stepId}`,
      async (signal): Promise<PreparedStep | null> => {
        const current = snapshot.peek();
        if (current?.conversation.id !== ref.id) return null;
        const turns = toTurns(current.messages);
        const step = turns
          .flatMap((turn, index) =>
            workSteps(
              turn,
              index !== turns.length - 1 || current.conversation.executionStatus !== "running",
            ),
          )
          .find((entry) => matches(entry, stepId));
        if (step?.kind !== "tool") return null;
        return {
          payload: await getConversationCall(ref.device, ref.id, step.call.id, signal),
          status: step.call.status,
        };
      },
      (prepared) => <ChatStepPanel conversation={ref} stepId={stepId} prepared={prepared} />,
    );
  });
  const close = () => setSelectedStep(null);
  return { content, close };
}

function matches(step: LogStep, id: string) {
  return step.kind === "tool" ? id === `tool:${step.call.id}` : id === step.key;
}

interface PreparedStep {
  payload: ToolCallPayload;
  status: ToolCallStatus;
}

interface ChatStepPanelProps {
  conversation: ConversationRef;
  stepId: string;
  prepared: PreparedStep | null;
}

/** Reuse the connection tool-call layout without loading a separate activity session. */
function ChatStepPanel(props: ChatStepPanelProps) {
  const { conversation, stepId, prepared } = props;
  const { snapshot, selected, switching } = useChat();
  const steps = Cell.derived(() => {
    const current = snapshot.get();
    // While another conversation loads, the snapshot still belongs to the previous one.
    if (current === null || switching.get()) return [];
    if (selected.get() === null) return [];
    const turns = toTurns(current.messages);
    for (const [index, turn] of turns.entries()) {
      const complete =
        index !== turns.length - 1 || current.conversation.executionStatus !== "running";
      const step = workSteps(turn, complete).find((entry) => matches(entry, stepId));
      if (step !== undefined) {
        // Refresh the inspector when a running call completes.
        const key = step.kind === "tool" ? `${stepId}:${step.call.status}` : stepId;
        return [{ key, step }];
      }
    }
    return [];
  });
  const missing = Cell.derived(() => steps.get().length === 0);
  return (
    <div class={activityClasses.toolCallPanel}>
      {For(
        steps,
        ({ step }) => (
          <StepDetail step={step} conversation={conversation} prepared={prepared} />
        ),
        { key: "key" },
      )}
      {If(missing, () => (
        <p class={classes.inspectorMissing}>
          This step is not in the currently loaded history. Load earlier chat messages to inspect
          it.
        </p>
      ))}
    </div>
  );
}

interface StepDetailProps {
  step: LogStep;
  conversation: ConversationRef;
  prepared: PreparedStep | null;
}

function StepDetail(props: StepDetailProps) {
  const { step, conversation, prepared } = props;
  if (step.kind === "tool") {
    const { call } = step;
    const duration = call.durationMs === null ? "In progress" : `${call.durationMs}ms`;
    const initial = prepared?.status === call.status ? prepared.payload : undefined;
    return (
      <>
        <header class={activityClasses.toolCallPanelHeader}>
          <h2 class={activityClasses.toolCallPanelTitle}>{call.label}</h2>
          <span
            data-status={call.status}
            class={[activityClasses.toolCallStatus, activityClasses.toolCallPanelStatus]}
          >
            {call.status}
          </span>
          <p class={activityClasses.toolCallPanelTool}>{call.tool}</p>
          <p class={activityClasses.toolCallPanelMetadata}>
            <ChatToolIcon name="plugin" />
            {duration}
          </p>
        </header>
        <ToolPayload call={call} conversation={conversation} initial={initial} />
      </>
    );
  }

  const title = step.kind === "message" ? "Progress update" : "Completed";

  const description = "Execution completed.";
  const body =
    step.kind === "message" ? (
      <div class={classes.inspectorMessage}>
        <Markdown text={step.text} device={conversation.device} />
      </div>
    ) : (
      <p class={classes.inspectorMissing}>{description}</p>
    );
  return (
    <>
      <header class={activityClasses.toolCallPanelHeader}>
        <h2 class={activityClasses.toolCallPanelTitle}>{title}</h2>
      </header>
      {body}
    </>
  );
}
