import { Cell, For, If } from "retend";
import { useCurrentRoute } from "retend/router";
import { Button, FadeScroll, Icon, type IconName } from "squire-ui";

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

    // A dropped pin or unpin shows at once, before the request confirms it.
    const pending = drag.pendingPin.get();
    const entries: SidebarEntry[] = current.map((row) => {
      const conversation = row.conversation;
      const pinnedAt = pending?.key === row.key ? pending.pinnedAt : conversation.pinnedAt;
      if (conversation.executionStatus !== "running") {
        runningDates.delete(row.key);
        return {
          kind: "conversation",
          key: row.key,
          row,
          pinnedAt,
          updatedAt: conversation.updatedAt,
        };
      }
      const updatedAt = runningDates.get(row.key) ?? conversation.updatedAt;
      runningDates.set(row.key, updatedAt);
      return {
        kind: "conversation",
        key: row.key,
        row: { ...row, conversation: { ...conversation, updatedAt } },
        pinnedAt,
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

  const dropTarget = isPinnedGroup ? drag.showPinnedGroupTarget : false;
  const dropOver = isPinnedGroup ? drag.isOverPin : false;
  const handleGroupEnter = isPinnedGroup ? drag.onPinnedGroupEnter : undefined;
  const handleGroupLeave = isPinnedGroup ? drag.onPinnedGroupLeave : undefined;

  return (
    <li
      data-drop-target={dropTarget}
      data-drop-over={dropOver}
      class={classes.historyGroup}
      onPointerEnter={handleGroupEnter}
      onPointerLeave={handleGroupLeave}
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
    </li>
  );
}

export function ChatSidebar() {
  const { groups, drag, isNew, listError, refreshConversationSummaries, presence, offlineDevices } =
    useChatSidebar();
  const { hasMoreChats, loadingMoreChats, loadMoreChats } = useChat();
  const dropBannerIcon = Cell.derived<IconName>(() =>
    drag.dropBannerUnpins.get() ? "pinOff" : "pin",
  );
  const dropBannerLabel = Cell.derived(() =>
    drag.dropBannerUnpins.get() ? "Drop here to unpin" : "Drop here to pin",
  );

  return (
    <div data-dragging-chat={drag.isDraggingAny} class={classes.sidebar}>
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
        <SidebarItem name="Plugins" icon="plugin" path="/plugins" />
        <SidebarItem name="Connections" icon="link" path="/connections" />
        {If(drag.showDropBanner, () => (
          <div
            data-over={drag.isOverDropBanner}
            class={[classes.pinDropZone, classes.pinDropZoneOverlay]}
            onPointerEnter={drag.onDropBannerEnter}
            onPointerLeave={drag.onDropBannerLeave}
          >
            <Icon name={dropBannerIcon} aria-hidden="true" />
            <span>{dropBannerLabel}</span>
          </div>
        ))}
      </div>
      <FadeScroll
        class={classes.historyScroll}
        onScroll={(event) =>
          drag.setHistoryScrollTop((event.currentTarget as HTMLElement).scrollTop)
        }
        onPointerEnter={drag.onHistoryScrollEnter}
        onPointerLeave={drag.onHistoryScrollLeave}
      >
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
