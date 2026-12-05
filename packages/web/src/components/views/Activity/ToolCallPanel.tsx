import { Cell, For, If, type AsyncCell } from "retend";
import { FadeScroll, Icon } from "squire-ui";

import {
  FileToolDetails,
  fileToolKind,
  prepareFileToolDetails,
  type PreparedFileToolDetails,
} from "@/components/ui/FileToolDetails";
import { useImageZoom, ZoomImage, zoomImageId } from "@/components/ui/ImageZoom/ImageZoom";
import { LoadingState } from "@/components/ui/LoadingState";
import {
  ParallelToolDetails,
  parallelToolCode,
  prepareParallelToolDetails,
  type PreparedParallelToolDetails,
} from "@/components/ui/ParallelToolDetails";
import { SkillToolDetails } from "@/components/ui/SkillToolDetails";
import { ToolValue, toolValueCode } from "@/components/ui/ToolValue";
import { blobAttachmentUrl, getThreadCall, getConnectionThread } from "@/platform/desktopClient";
import type { DesktopMessageOf } from "@/platform/desktopEvents";
import { type DeviceId } from "@/platform/deviceScope";
import { getLocale } from "@/platform/host";
import { onEventFrom } from "@/scopes/DesktopEventsScope";

import { ClientIcon, clientIconSrc } from "./ClientName";
import { prepareHighlightedCode } from "./HighlightedCode";
import { toolCallName } from "./ToolCall";
import type { ToolCallDetail } from "./ToolCalls";

import classes from "./Activity.module.css";

interface PanelMedia {
  mimeType: string;
  url: string;
}

interface ToolCallPanelProps {
  entryId: string;
  /** The computer that recorded the entry, and serves its attachments. */
  device: DeviceId;
  prepared: PreparedToolCallPanel;
}

interface ConnectionThreadInfo {
  title: string;
  client: string;
}

interface PanelItem {
  name: string;
  detail?: string;
  body: unknown;
  media?: PanelMedia;
}

function row(name: string, body: unknown, detail?: string): PanelItem {
  return { name, body, detail };
}

function inputItems(call: ToolCallDetail): PanelItem[] {
  return Object.entries(call.args)
    .filter(([name]) => name !== "thread_id" && !(call.tool === "shell" && name === "summary"))
    .map(([name, body]) => row(name, body));
}

function outputItems(call: ToolCallDetail, device: DeviceId): PanelItem[] {
  const result = call.result;
  if (!result) return [row("result", "No result yet.")];
  if (result.error) return [row("error", result.error.message, "error")];
  const content = result.structuredContent!;
  const rows = [row("result", content)];
  return rows.concat(
    (result.attachments ?? []).map((attachment, index) => ({
      name: `attachment ${index + 1}`,
      body: attachment.name ?? "Attachment",
      media: {
        mimeType: attachment.mimeType,
        // From the computer that recorded it, which may not be this one.
        url: blobAttachmentUrl(device, attachment.hash),
      },
    })),
  );
}

interface PanelSectionProps {
  rows: AsyncCell<PanelItem[]>;
  title: string;
}

function mediaElement(media: PanelMedia, name: string) {
  if (media.mimeType.startsWith("image/")) {
    return <PanelImage media={media} name={name} />;
  }
  if (media.mimeType.startsWith("audio/")) {
    return <audio src={media.url} controls={"true" as const} class={classes.toolCallPanelMedia} />;
  }
  if (media.mimeType.startsWith("video/")) {
    return <video src={media.url} controls={"true" as const} class={classes.toolCallPanelMedia} />;
  }
  return (
    <a href={media.url} download="">
      Download {media.mimeType}
    </a>
  );
}

interface PanelImageProps {
  media: PanelMedia;
  name: string;
}

function PanelImage(props: PanelImageProps) {
  const { media, name } = props;
  const id = zoomImageId();
  const openZoom = useImageZoom();
  const onClick = (event: MouseEvent) => {
    if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    event.preventDefault();
    openZoom({ id, src: media.url, alt: name });
  };
  return (
    <a
      href={media.url}
      target="_blank"
      rel="noreferrer"
      class={classes.toolCallPanelImage}
      onClick={onClick}
    >
      <ZoomImage id={id} src={media.url} alt={name} />
    </a>
  );
}

function PanelSection(props: PanelSectionProps) {
  const { rows, title } = props;
  return (
    <section class={classes.toolCallPanelSection}>
      <h3 class={classes.toolCallPanelSectionTitle}>{title}</h3>
      <ol class={classes.toolCallPanelRows}>
        {For(rows, (row) => (
          <li data-status={row.detail} class={classes.toolCallPanelRow}>
            <div class={classes.toolCallPanelRowHeader}>
              <strong>{row.name}</strong>
              {If(row.detail, (detail) => (
                <span>{detail}</span>
              ))}
            </div>
            <div class={classes.toolCallPanelValueScroll}>
              <ToolValue value={row.body} error={row.detail === "error"} />
            </div>
            {If(row.media, (media) => mediaElement(media, row.name))}
          </li>
        ))}
      </ol>
    </section>
  );
}

/**
 * Prepare the entry, thread and highlighted values together so the panel updates atomically
 * when selection changes.
 */
export interface PreparedToolCallPanel {
  detail: ToolCallDetail;
  session: ConnectionThreadInfo;
  /** File previews prepared with the panel data. */
  file: PreparedFileToolDetails | null;
  parallel: PreparedParallelToolDetails | null;
}

export async function loadToolCallPanel(
  entryId: string,
  device: DeviceId,
  signal: AbortSignal,
): Promise<PreparedToolCallPanel> {
  const detail = await getThreadCall<ToolCallDetail>(device, entryId, signal);
  const thread = await getConnectionThread<ConnectionThreadInfo>(device, detail.threadId, signal);
  const kind = fileToolKind(detail.tool);
  const output = detail.result?.structuredContent;
  const error = detail.result?.error?.message ?? detail.error;

  if (detail.tool === "multi_tool_use_parallel") {
    const calls = detail.args.calls;
    const parallel = await prepareParallelToolDetails({
      calls,
      output,
      status: detail.status,
      error,
    });
    await prepareHighlightedCode(parallelToolCode({ calls, output, status: detail.status }));
    return { detail, session: thread, file: null, parallel };
  }

  if (kind !== null) {
    const file = await prepareFileToolDetails({
      kind,
      args: detail.args,
      output: output ?? null,
      status: detail.status,
      error,
    });
    return { detail, session: thread, file, parallel: null };
  }

  if (detail.tool !== "use_skills") {
    const items = [...inputItems(detail), ...outputItems(detail, device)];
    await prepareHighlightedCode(items.flatMap((item) => toolValueCode(item.body)));
  }
  return { detail, session: thread, file: null, parallel: null };
}

function useToolCallPanelState(entryId: string, device: DeviceId, prepared: PreparedToolCallPanel) {
  let initial: PreparedToolCallPanel | null = prepared;
  const entry = Cell.derivedAsync(async (_get, signal) => {
    if (initial !== null) {
      const value = initial;
      initial = null;
      return value;
    }
    return loadToolCallPanel(entryId, device, signal);
  });
  const detail = Cell.derivedAsync(async (get) => (await get(entry)).detail);
  const file = Cell.derivedAsync(async (get) => (await get(entry)).file);
  const parallel = Cell.derivedAsync(async (get) => (await get(entry)).parallel);
  const session = Cell.derivedAsync(async (get) => (await get(entry)).session);
  const tool = Cell.derivedAsync(async (get) => (await get(detail)).tool);
  const normalizedName = Cell.derivedAsync(async (get) => {
    const current = await get(detail);
    return toolCallName(current.tool, current.description);
  });
  const status = Cell.derivedAsync(async (get) => (await get(detail)).status);
  const startedAt = Cell.derivedAsync(async (get) => (await get(detail)).startedAt);
  const dateRan = Cell.derivedAsync(async (get) =>
    new Date(await get(startedAt)).toLocaleString(getLocale(), {
      dateStyle: "medium",
      timeStyle: "short",
    }),
  );
  const duration = Cell.derivedAsync(async (get) => {
    const milliseconds = (await get(detail)).durationMs;
    return milliseconds === null ? "In progress" : `${milliseconds}ms`;
  });
  const threadClient = Cell.derivedAsync(async (get) => (await get(session))?.client ?? "");
  const threadTitle = Cell.derivedAsync(async (get) => (await get(session))?.title ?? "");

  const refreshEntry = async (event: DesktopMessageOf<"activity">) => {
    let current;
    try {
      current = await detail.get();
    } catch {
      return;
    }
    if (
      (event.threadId === undefined || event.threadId === current.threadId) &&
      current.status === "running"
    ) {
      entry.revalidate();
    }
  };
  onEventFrom(
    Cell.derived(() => device),
    "activity",
    (event) => void refreshEntry(event),
  );
  const inputRows = Cell.derivedAsync(async (get) => inputItems(await get(detail)));
  const rows = Cell.derivedAsync(async (get) => outputItems(await get(detail), device));

  const loadError = Cell.derived(() => entry.error.get()?.message ?? null);
  const showPanel = Cell.derived(() => entry.error.get() === null);
  const retry = () => entry.revalidate();
  return {
    showPanel,
    normalizedName,
    status,
    tool,
    duration,
    startedAt,
    dateRan,
    threadClient,
    threadTitle,
    detail,
    file,
    parallel,
    inputRows,
    rows,
    loadError,
    retry,
  };
}

/**
 * Render a prepared connection entry. SidePanel manages content transitions; activity events
 * refresh the displayed entry.
 */
export function ToolCallPanel(props: ToolCallPanelProps) {
  const s = useToolCallPanelState(props.entryId, props.device, props.prepared);

  return If(s.showPanel, {
    true: () => (
      <div class={classes.toolCallPanel}>
        <div class={classes.toolCallPanelHeader}>
          <h2 class={classes.toolCallPanelTitle}>{s.normalizedName}</h2>
          <span
            data-status={s.status}
            class={[classes.toolCallStatus, classes.toolCallPanelStatus]}
          >
            {s.status}
          </span>
          <p class={classes.toolCallPanelTool}>{s.tool}</p>
          <p class={classes.toolCallPanelMetadata}>
            <Icon name="bolt" class={classes.toolCallPanelIcon} />
            {s.duration}
            <Icon name="clock" class={classes.toolCallPanelIcon} />
            <time {...{ datetime: s.startedAt }}>{s.dateRan}</time>
          </p>
        </div>
        <section class={classes.toolCallPanelSection}>
          <h3 class={classes.toolCallPanelSectionTitle}>Thread</h3>
          <div class={classes.toolCallPanelThread}>
            {If(s.threadClient, (client) =>
              If(clientIconSrc(client), () => (
                <ClientIcon name={client} class={classes.toolCallPanelThreadIcon} />
              )),
            )}
            <FadeScroll direction="horizontal" class={classes.toolCallPanelThreadTitleScroll}>
              <span class={classes.toolCallPanelThreadTitle}>{s.threadTitle}</span>
            </FadeScroll>
          </div>
        </section>
        {If(s.detail, (call) => {
          const skills = call.tool === "use_skills";
          const plain =
            fileToolKind(call.tool) === null && call.tool !== "multi_tool_use_parallel" && !skills;
          return (
            <>
              {If(s.parallel, (preparedCalls) => (
                <ParallelToolDetails prepared={preparedCalls} />
              ))}
              {If(s.file, (preparedFile) => (
                <FileToolDetails prepared={preparedFile} />
              ))}
              {If(skills, () => (
                <SkillToolDetails
                  args={call.args}
                  output={call.result?.structuredContent}
                  status={call.status}
                  error={call.result?.error?.message ?? call.error}
                />
              ))}
              {If(plain, () => (
                <>
                  <PanelSection rows={s.inputRows} title="Input" />
                  <PanelSection rows={s.rows} title="Output" />
                </>
              ))}
            </>
          );
        })}
      </div>
    ),
    false: () => (
      <LoadingState region label="Fetching tool call…" error={s.loadError} onRetry={s.retry} />
    ),
  });
}
