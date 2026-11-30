import type { Cell } from "retend";

import type { BrowserPresence } from "@/platform/browserViewer";
import type { DeviceId } from "@/platform/deviceScope";
import { useChat } from "@/scopes/ChatScope";

import type { ChatDragController } from "./chatDrag";
import type { SidebarEntry } from "./chatModel";
import { HistoryRow } from "./HistoryRow";
import { SplitHistoryRow } from "./SplitHistoryRow";

interface SidebarEntryRowProps {
  entry: SidebarEntry;
  presence: Cell<Map<DeviceId, BrowserPresence>>;
  offlineDevices: Cell<Set<DeviceId>>;
  drag: ChatDragController;
}

/** One keyed sidebar row: a chat or a split. Its kind never changes for a key, so it is chosen
 * once. */
export function SidebarEntryRow(props: SidebarEntryRowProps) {
  const { entry, presence, offlineDevices, drag } = props;
  const { conversations, splitGroups } = useChat();
  if (entry.kind === "split") {
    return (
      <SplitHistoryRow
        id={entry.key}
        initial={entry.group}
        splitGroups={splitGroups}
        conversations={conversations}
        offlineDevices={offlineDevices}
        drag={drag}
      />
    );
  }
  return (
    <HistoryRow
      id={entry.key}
      initial={entry.row}
      conversations={conversations}
      presence={presence}
      offlineDevices={offlineDevices}
      drag={drag}
    />
  );
}
