import { Cell, For, If } from "retend";
import { useCurrentRoute } from "retend/router";
import { Button, FadeScroll, Icon } from "squire-ui";

import { AppLink } from "@/components/ui/AppLink";
import { ErrorToast } from "@/components/ui/ErrorToast";
import { LoadMore } from "@/components/ui/LoadMore";
import { AccountMenu } from "@/components/ui/Sidebar/AccountMenu";
import { SidebarItem } from "@/components/ui/Sidebar/SidebarItem";
import type { BrowserPresence } from "@/platform/browserViewer";
import { refKey, type DeviceId } from "@/platform/deviceScope";
import { useDevicePresence } from "@/scopes/BrowserPresenceScope";
import { chatPath, useChat } from "@/scopes/ChatScope";
import { compareConversations } from "@/scopes/conversationSync";

import type { ChatDragController } from "./chatDrag";
import { ChatDragPreview } from "./ChatDragPreview";
import { groupSidebarEntries, type SidebarEntry, type SidebarSection } from "./chatModel";
import { SidebarEntryRow } from "./SidebarEntryRow";

import classes from "./Chat.module.css";
import sidebarClasses from "@/components/ui/Sidebar/Sidebar.module.css";

function useChatSidebar() {
  const {
    conversations,
    splitGroups,
    routeSelected,
    activeSplitId,
    clock,
    listError,
    offlineDevices,
    refreshConversationSummaries,
    drag,
  } = useChat();
  const { presence } = useDevicePresence();
  const route = useCurrentRoute();
  const isNew = Cell.derived(() => {
    return (
      routeSelected.get() === null &&
      activeSplitId.get() === null &&
      (route.get().path === "/" || route.get().path === "/chat")
    );
  });
  // Hold a running chat's sort timestamp steady until its run finishes. Tool events still
  // update the row itself, but cannot repeatedly move it through the history.
  const runningDates = new Map<string, string>();
  const groups = Cell.derived((): SidebarSection[] => {
    const current = conversations.get();
    const present = new Set(current.map((row) => row.key));
    for (const key of runningDates.keys()) if (!present.has(key)) runningDates.delete(key);

    const entries: SidebarEntry[] = current.map((row) => {
      const conversation = row.conversation;
      if (conversation.executionStatus !== "running") {
        runningDates.delete(row.key);
        return {
          kind: "conversation",
          key: row.key,
          row,
          pinnedAt: conversation.pinnedAt,
          updatedAt: conversation.updatedAt,
        };
      }
      const updatedAt = runningDates.get(row.key) ?? conversation.updatedAt;
      runningDates.set(row.key, updatedAt);
      return {
        kind: "conversation",
        key: row.key,
        row: { ...row, conversation: { ...conversation, updatedAt } },
        pinnedAt: conversation.pinnedAt,
        updatedAt,
      };
    });

    // A split is as recent as its latest chat, so one with work going on inside it keeps its place
    // near the top rather than sinking to when the split was last rearranged.
    const updatedAtByKey = new Map(entries.map((entry) => [entry.key, entry.updatedAt]));
    for (const split of splitGroups.get()) {
      let updatedAt = split.updatedAt;
      for (const ref of split.refs) {
        const member = updatedAtByKey.get(refKey(ref));
        if (member !== undefined && Date.parse(member) > Date.parse(updatedAt)) updatedAt = member;
      }
      entries.push({
        kind: "split",
        key: `split:${split.id}`,
        group: split,
        pinnedAt: split.pinnedAt,
        updatedAt,
      });
    }

    entries.sort(compareConversations);
    return groupSidebarEntries(entries, clock.get());
  });

  return {
    groups,
    drag,
    isNew,
    listError,
    refreshConversationSummaries,
    presence,
    offlineDevices,
  };
}

interface HistoryGroupProps {
  group: SidebarSection;
  groups: Cell<SidebarSection[]>;
  presence: Cell<Map<DeviceId, BrowserPresence>>;
  offlineDevices: Cell<Set<DeviceId>>;
  drag: ChatDragController;
}

/** Render a pinned or dated section of chat and split-group links. */
function HistoryGroup(props: HistoryGroupProps) {
  const { group, groups, presence, offlineDevices, drag } = props;
  const isPinnedGroup = group.key === "pinned";
  // Key on the oldest row so a section keeps its identity as newer chats arrive above it.
  const headingId = `chat-group-${group.key.replace(/\W+/g, "-")}`;
  // Read current group data because keyed rows persist across list updates.
  const current = Cell.derived(() => {
    return groups.get().find((candidate) => {
      return candidate.key === group.key;
    });
  });
  // The rows read live conversation data separately. Only publish a new list when its
  // membership or order changes, so streaming updates do not restart list animations.
  let previousEntries = group.entries;
  const entries = Cell.derived(() => {
    const next = current.get()?.entries ?? [];
    if (
      next.length === previousEntries.length &&
      next.every((entry, i) => entry.key === previousEntries[i].key)
    ) {
      return previousEntries;
    }
    previousEntries = next;
    return next;
  });
  // Labels age with the clock, so read the current one rather than the one this row was made with.
  const label = Cell.derived(() => {
    return current.get()?.label ?? group.label;
  });

  const groupRef = isPinnedGroup ? drag.pinnedRef : undefined;
  const dropTarget = isPinnedGroup ? drag.showPinnedGroupTarget : false;
  const dropOver = isPinnedGroup ? drag.isOverPin : false;

  return (
    <li
      ref={groupRef}
      data-drop-target={dropTarget}
      data-drop-over={dropOver}
      class={classes.historyGroup}
    >
      <div class={classes.historyHeadingRow}>
        <h3 id={headingId} title={label} class={classes.historyHeading}>
          {label}
        </h3>
        {If(isPinnedGroup && drag.showPinnedGroupTarget, () => (
          <span class={classes.historyDropHint}>Drop to pin</span>
        ))}
      </div>
      <ul aria-labelledby={headingId} class={classes.historyGroupList}>
        {For(
          entries,
          (entry) => (
            <li class={classes.historyGroupRow}>
              <SidebarEntryRow
                entry={entry}
                presence={presence}
                offlineDevices={offlineDevices}
                drag={drag}
              />
            </li>
          ),
          { key: "key" },
        )}
      </ul>
      {If(isPinnedGroup && drag.showUnpinBanner, () => (
        <div ref={drag.unpinBannerRef} data-over={drag.isOverUnpin} class={classes.pinDropZone}>
          <Icon name="pinOff" aria-hidden="true" />
          <span>Drop here to unpin</span>
        </div>
      ))}
    </li>
  );
}

export function ChatSidebar() {
  const { groups, drag, isNew, listError, refreshConversationSummaries, presence, offlineDevices } =
    useChatSidebar();
  const { hasMoreChats, loadingMoreChats, loadMoreChats } = useChat();

  return (
    <div ref={drag.sidebarRef} data-dragging-chat={drag.isDraggingAny} class={classes.sidebar}>
      <ErrorToast error={drag.pinError} />
      <div class={classes.sidebarNav}>
        <AppLink
          href={chatPath(null)}
          data-selected={isNew}
          title="New chat"
          class={sidebarClasses.sidebarItem}
        >
          <Icon name="plus" aria-hidden="true" class={sidebarClasses.sidebarItemIcon} />
          <span>New</span>
        </AppLink>
        <SidebarItem name="Routines" icon="routine" path="/routines" />
        <SidebarItem name="Plugins" icon="plugin" path="/plugins" />
        <SidebarItem name="Connections" icon="link" path="/connections" />
        {If(drag.showPinBanner, () => (
          <div
            ref={drag.pinBannerRef}
            data-over={drag.isOverPin}
            class={[classes.pinDropZone, classes.pinDropZoneOverlay]}
          >
            <Icon name="pin" aria-hidden="true" />
            <span>Drop here to pin</span>
          </div>
        ))}
      </div>
      <FadeScroll ref={drag.scrollRef} class={classes.historyScroll}>
        {If(listError, (message) => (
          <div role="alert" class={classes.historyError}>
            <p title={message}>{message}</p>
            <Button variant="outline" onClick={refreshConversationSummaries}>
              Retry
            </Button>
          </div>
        ))}
        <ul aria-label="Chats" class={classes.history}>
          {For(
            groups,
            (group) => (
              <HistoryGroup
                group={group}
                groups={groups}
                presence={presence}
                offlineDevices={offlineDevices}
                drag={drag}
              />
            ),
            { key: "key" },
          )}
        </ul>

        <LoadMore
          hasMore={hasMoreChats}
          loading={loadingMoreChats}
          label="Load older chats"
          loadingLabel="Fetching older chats…"
          onLoad={loadMoreChats}
        />
      </FadeScroll>
      <AccountMenu />
      <ChatDragPreview drag={drag} />
    </div>
  );
}
