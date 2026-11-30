import { AsyncCell, Cell, If } from "retend";
import { useRouteQuery } from "retend/router";
import { Icon, type IconName } from "squire-ui";

import { pluginIconUrl } from "@/platform/desktopClient";
import type { DeviceId } from "@/platform/deviceScope";
import { useColorScheme } from "@/scopes/ColorSchemeScope";
import { formatDateRelative } from "@/utils/date";
import { shellCommandIcon, shellCommandPreview } from "@/utils/shellIcon";

import type { ToolCallType } from "./ToolCalls";

import classes from "./Activity.module.css";

interface ToolCallProps {
  /** Stable entry ID used as the row key. */
  id: string;
  /** The computer the entry was recorded on, which serves its plugin icon. */
  device: DeviceId;
  call: AsyncCell<ToolCallType>;
  index: Cell<number>;
  revealFrom: Cell<number | null>;
}

const TOOL_CALLS = {
  start_thread: ["Start Thread", "start"],
  ping: ["Ping", "bolt"],
  multi_tool_use_parallel: ["Parallel Tool Call", "parallel"],
  shell: ["Shell", "shell"],
  edit_files: ["Edit Files", "edit"],
  write_files: ["Write Files", "edit"],
  delete: ["Delete", "edit"],
  read_files: ["Read Files", "file"],
  search_files: ["Search Files", "search"],
  search_file_contents: ["Search File Contents", "search"],
  check_job: ["Check Job", "clock"],
  cancel_job: ["Cancel Job", "cancel"],
  get_file_tree: ["Get File Tree", "grid"],
  use_skills: ["Use Skills", "brain"],
  read_skill_resources: ["Read Skill Resources", "info"],
  web_search: ["Web Search", "search"],
  web_search_images: ["Image Search", "search"],
  fetch_page: ["Fetch Page", "browser"],
  list_routine_events: ["Routine Events", "routine"],
  create_routine: ["Create Routine", "routine"],
  update_routine: ["Update Routine", "routine"],
  get_routines: ["Get Routines", "routine"],
} as const satisfies Record<string, readonly [string, IconName]>;

export type ToolCallName = keyof typeof TOOL_CALLS;

/** Server-provided call label when present, falling back to the friendly tool name. */
export function toolCallName(tool: string, description?: string): string {
  if (description?.trim() && description !== tool) {
    return description;
  }
  return tool in TOOL_CALLS ? TOOL_CALLS[tool as ToolCallName][0] : tool;
}

export function ToolCall(props: ToolCallProps) {
  const { id, device, call, index, revealFrom } = props;
  const colorScheme = useColorScheme();
  // The `entry` query parameter selects the open tool-call panel.
  const query = useRouteQuery();
  const openEntry = query.get("entry");
  const isOpen = Cell.derived(() => openEntry.get() === id);
  const normalizedName = Cell.derivedAsync(async (get) => {
    const current = await get(call);
    return toolCallName(current.tool, current.description);
  });
  const iconName = Cell.derivedAsync(async (get) => {
    const current = await get(call);
    if (current.tool === "shell") return shellCommandIcon(current.command);
    return TOOL_CALLS[current.tool]?.[1] ?? "card";
  });
  const pluginIcon = Cell.derivedAsync(async (get) => {
    const { pluginId } = await get(call);
    return pluginId ? pluginIconUrl(device, pluginId, get(colorScheme)) : null;
  });
  const timeRan = Cell.derivedAsync(async (get) =>
    formatDateRelative((await get(call)).startedAt, { timeStyle: "medium" }),
  );
  const status = Cell.derivedAsync(async (get) => (await get(call)).status);
  const metadetail = Cell.derivedAsync(async (get) => {
    const current = await get(call);
    const command = shellCommandPreview(current.command);
    return current.action ?? (command || null) ?? current.metadata ?? "";
  });
  const hasMetadetail = Cell.derivedAsync(async (get) => (await get(metadetail)) !== "");
  const revealed = Cell.derived(() => {
    const from = revealFrom.get();
    return from !== null && index.get() >= from;
  });
  const revealIndex = Cell.derived(() => {
    const from = revealFrom.get();
    return from === null ? 0 : Math.max(0, index.get() - from);
  });
  const revealStyle = Cell.derived(() => ({
    "--tool-call-reveal-index": revealIndex.get(),
  }));

  // Use the stable ID directly. Awaiting the call would also wait for repeated list refreshes
  // during agent activity.
  // The `entry` query parameter selects the open tool-call panel, and `device` says which
  // computer holds that entry. The entry is written last so the panel never reads the previous
  // entry against the new computer.
  const togglePanel = () => {
    if (openEntry.get() === id) {
      void query.delete("entry", "device");
      return;
    }
    void (async () => {
      await query.set("device", device);
      await query.set("entry", id);
    })();
  };

  return (
    <li data-revealed={revealed} class={classes.toolCallListItemContainer} style={revealStyle}>
      <button
        type="button"
        data-selected={isOpen}
        class={classes.toolCallListItem}
        onClick={togglePanel}
      >
        <div data-has-metadetail={hasMetadetail} class={classes.toolCall}>
          <span aria-hidden="true" class={classes.toolCallIcon}>
            {If(pluginIcon, {
              true: (src) => <img src={src} alt="" class={classes.toolCallIconLogo} />,
              false: () => <Icon name={iconName} class={classes.toolCallIconGlyph} />,
            })}
          </span>
          <span class={classes.toolCallName}>
            {normalizedName}
            <span class={classes.toolCallMetadetail}>{metadetail}</span>
          </span>
          <span class={classes.toolCallDetails}>
            <time class={classes.toolCallTime}>{timeRan}</time>•
            <span data-status={status} class={classes.toolCallStatus}>
              {status}
            </span>
          </span>
        </div>
      </button>
    </li>
  );
}
