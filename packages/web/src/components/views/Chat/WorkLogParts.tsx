import { Await, Cell, If } from "retend";

import {
  FileToolDetails,
  fileToolKind,
  prepareFileToolDetails,
} from "@/components/ui/FileToolDetails";
import {
  ParallelToolDetails,
  prepareParallelToolDetails,
} from "@/components/ui/ParallelToolDetails";
import { SkillToolDetails } from "@/components/ui/SkillToolDetails";
import { ToolValue } from "@/components/ui/ToolValue";
import { type ToolCallPayload, getConversationCall } from "@/platform/desktopClient";
import type { ConversationToolCall, ToolCallStatus } from "@/platform/desktopEvents";
import type { ConversationRef } from "@/platform/deviceScope";
import { useChat } from "@/scopes/ChatScope";
import { shellCommandPreview } from "@/utils/shellIcon";

import {
  actionPluginId,
  formatStepDuration,
  resultAttachments,
  resultText,
  toolIcon,
} from "./chatModel";
import { ToolAttachments } from "./WorkLogPayloads";
import { ToolStep } from "./WorkLogToolStep";

import classes from "./WorkLog.module.css";

const OUTCOMES: Partial<Record<ToolCallStatus, string>> = {
  error: "Failed",
  skipped: "Skipped",
  interrupted: "Outcome unknown",
  cancelled: "Cancelled",
  rejected: "Rejected",
};

/** Selectable execution row; details open in the side panel. */
interface ToolCallStepProps {
  call: Cell<ConversationToolCall>;
}

export function ToolCallStep(props: ToolCallStepProps) {
  const { call } = props;
  const { selectedStep, setSelectedStep } = useChat();
  const key = `tool:${call.get().id}`;
  const active = Cell.derived(() => selectedStep.get() === key);
  const status = Cell.derived(() => call.get().status);
  const label = Cell.derived(() => call.get().label);
  const title = Cell.derived(() => `Inspect ${call.get().label}`);
  const icon = Cell.derived(() => {
    const current = call.get();
    return toolIcon(current.tool, current.command);
  });
  const pluginId = Cell.derived(() => actionPluginId(call.get()));
  const subtitle = Cell.derived(() => {
    const current = call.get();
    if (current.action) return { text: current.action, title: current.action };
    if (current.command) {
      const preview = shellCommandPreview(current.command);
      return preview ? { text: preview, title: current.command } : null;
    }
    return null;
  });
  const outcome = Cell.derived(() => {
    const current = call.get();
    return (
      OUTCOMES[current.status] ??
      (current.durationMs === null ? "" : formatStepDuration(current.durationMs))
    );
  });
  // Clicking the open step again closes the panel, like the Activity view.
  const togglePanel = () => {
    setSelectedStep(active.get() ? null : key);
  };
  return (
    <ToolStep
      label={label}
      icon={icon}
      status={status}
      pluginId={pluginId}
      selected={active}
      title={title}
      outcome={outcome}
      onSelect={togglePanel}
    >
      {If(subtitle, (detail) => (
        <span title={detail.title} class={classes.toolActionName}>
          {detail.text}
        </span>
      ))}
    </ToolStep>
  );
}

interface ToolPayloadProps {
  call: ConversationToolCall;
  /** The conversation the call belongs to, on whichever computer it lives. */
  conversation: ConversationRef;
  initial?: ToolCallPayload;
}

/** Structured tool-call viewer with file and parallel-call support. */
interface ToolDetail {
  payload: ToolCallPayload;
  output: unknown;
  file: Awaited<ReturnType<typeof prepareFileToolDetails>> | null;
  parallel: Awaited<ReturnType<typeof prepareParallelToolDetails>> | null;
}

/** Fetch a call's payload and prepare the previews its tool needs. */
async function loadToolDetail(
  call: ConversationToolCall,
  conversation: ConversationRef,
  initial: ToolCallPayload | undefined,
  signal: AbortSignal,
): Promise<ToolDetail> {
  const payload =
    initial ?? (await getConversationCall(conversation.device, conversation.id, call.id, signal));
  const result = payload.result;
  const raw =
    result !== null && typeof result === "object" && "structuredContent" in result
      ? result.structuredContent
      : null;
  const output = call.error ?? (raw === null || raw === undefined ? resultText(result) : raw);
  const kind = fileToolKind(call.tool);
  // Prepare file preview tokens with the call so the panel renders complete content.
  const parallel =
    call.tool === "multi_tool_use_parallel"
      ? await prepareParallelToolDetails({
          calls:
            payload.args !== null && typeof payload.args === "object" && "calls" in payload.args
              ? payload.args.calls
              : null,
          output: raw,
          status: call.status,
          error: call.error,
        })
      : null;
  const file =
    kind === null
      ? null
      : await prepareFileToolDetails({
          kind,
          args: payload.args,
          output: raw,
          status: call.status,
          error: call.error,
        });
  return { payload, output, file, parallel };
}

export function ToolPayload(props: ToolPayloadProps) {
  const { call, conversation, initial } = props;
  const detail = Cell.derivedAsync(async (_get, signal) => {
    return await loadToolDetail(call, conversation, initial, signal);
  });
  const error = Cell.derived(() => detail.error.get()?.message ?? null);
  return (
    <Await
      fallback={
        <p class={classes.io}>
          {If(error, {
            true: () => (
              <>
                <span>{error}</span>
                <button type="button" onClick={() => detail.revalidate()}>
                  Retry
                </button>
              </>
            ),
            false: () => "Loading call details…",
          })}
        </p>
      }
    >
      {If(detail, (data) => {
        const { payload, output, file, parallel } = data;
        const attachments = resultAttachments(payload.result);
        const skills = call.tool === "use_skills";
        const plain = file === null && parallel === null && !skills;
        return (
          <>
            {If(parallel, (prepared) => (
              <ParallelToolDetails prepared={prepared} />
            ))}
            {If(file, (prepared) => (
              <FileToolDetails prepared={prepared} />
            ))}
            {If(skills, () => (
              <SkillToolDetails
                args={payload.args}
                output={output}
                status={call.status}
                error={call.error}
              />
            ))}
            {If(plain, () => (
              <>
                <section class={classes.io}>
                  <h3 class={classes.ioHeading}>Input</h3>
                  <ToolValue value={payload.args} />
                </section>
                {If(output !== "", () => (
                  <section class={classes.io}>
                    <h3 class={classes.ioHeading}>Output</h3>
                    <ToolValue value={output} error={call.error !== null} />
                  </section>
                ))}
              </>
            ))}
            {If(attachments.length > 0, () => (
              <ToolAttachments attachments={attachments} device={conversation.device} />
            ))}
          </>
        );
      })}
    </Await>
  );
}
