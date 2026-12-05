import { Cell } from "retend";
import { useWindowEventListener, useWindowSize } from "retend-utils/hooks";

import { pinConversation } from "@/platform/desktopClient";
import type { DesktopConversation } from "@/platform/desktopEvents";
import { refKey, type ConversationRef } from "@/platform/deviceScope";
import type { ConversationRow } from "@/scopes/conversationSync";
import { useLayout } from "@/scopes/LayoutScope";
import { MAX_SPLIT_PANES, type SplitGroup } from "@/scopes/splitChatStore";

import { plainPreview } from "./chatModel";

const DRAG_THRESHOLD_PX = 6;
/** Approximate vertical extent of the pinned section heading and each pinned row for visibility. */
const PINNED_HEADING_HEIGHT_PX = 28;
const PINNED_ROW_HEIGHT_PX = 54;
const PINNED_VISIBLE_SLACK_PX = 24;

export type DraggedItem =
  | {
      kind: "conversation";
      key: string;
      ref: ConversationRef;
      pinned: boolean;
    }
  | {
      kind: "split";
      key: string;
      splitId: string;
      paneCount: number;
      pinned: boolean;
    };

export interface FloatingDrag {
  key: string;
  kind: "conversation" | "split";
  paneCount?: number;
  title: string;
  preview: string;
  selected: boolean;
  /** How far the pointer has moved since the press. CSS anchors the preview to the dragged row
   * and translates it by this; a cancelled drag eases it back to zero. */
  dx: number;
  dy: number;
  returning: boolean;
}

/** Where a dragged chat lands: open on its own, or as pane `slot` of a split of `total` panes. */
export type SnapTarget = { kind: "open" } | { kind: "snap"; slot: number; total: number };

type DropZone = "pin" | "unpin";

type PendingPress =
  | {
      kind: "conversation";
      pointerId: number;
      row: ConversationRow;
      selected: boolean;
      startX: number;
      startY: number;
    }
  | {
      kind: "split";
      pointerId: number;
      group: SplitGroup;
      title: string;
      subtitle: string;
      selected: boolean;
      startX: number;
      startY: number;
    };

interface ActiveDrag {
  pointerId: number;
  startX: number;
  startY: number;
}

interface PinInput {
  ref: ConversationRef;
  pinned: boolean;
}

/** A pin or unpin sent but not yet confirmed: the sidebar shows the row there meanwhile. */
export interface PendingPin {
  key: string;
  pinnedAt: string | null;
}

export interface ChatDragOptions {
  pinnedCount: Cell<number>;
  /** Currently open single conversation, or null on New Chat / split route. */
  routeSelected: Cell<ConversationRef | null>;
  /** Currently open split group, or null when not on a split route. */
  activeSplit: Cell<SplitGroup | null>;
  conversationUpdated: (ref: ConversationRef, updated: DesktopConversation) => void;
  setSplitPinned: (splitId: string, pinned: boolean) => void;
  onSnapDrop: (ref: ConversationRef, target: SnapTarget) => void;
}

export type ChatDragController = ReturnType<typeof useChatDrag>;

function splitRowKey(splitId: string) {
  return `split:${splitId}`;
}

/** Pointer-event drag state for the chat sidebar: drag a chat or split row to pin or unpin it,
 * or drag a chat into the workspace to open it or snap it into a split. */
export function useChatDrag(options: ChatDragOptions) {
  const {
    pinnedCount,
    routeSelected,
    activeSplit,
    conversationUpdated,
    setSplitPinned,
    onSnapDrop,
  } = options;
  const { sidebarIsOpen, effectiveSidebarWidth, dockedSidebarWidth, prefersReducedMotion } =
    useLayout();
  const { width: windowWidth, height: windowHeight } = useWindowSize();

  const hasPinnedGroup = Cell.derived(() => pinnedCount.get() > 0);

  const dragging = Cell.source<DraggedItem | null>(null);
  const hiddenKey = Cell.source<string | null>(null);
  const floating = Cell.source<FloatingDrag | null>(null);
  const overZone = Cell.source<DropZone | null>(null);
  const snapTarget = Cell.source<SnapTarget | null>(null);
  const pinnedVisible = Cell.source(false);

  let pending: PendingPress | null = null;
  let active: ActiveDrag | null = null;
  let historyScrollTop = 0;
  let pointerOverHistoryScroll = false;
  let pointerOverPinnedGroup = false;
  let pointerOverDropBanner = false;
  let lastPointerX = 0;
  let lastPointerY = 0;
  /** Mounted chat workspaces; drops into the main area only count while one is on screen. */
  let workspaceMounts = 0;
  /** Swallow the click that follows releasing a drag; the next press clears it if none came. */
  let suppressClick = false;

  const pendingPin = Cell.source<PendingPin | null>(null);
  // The row moves as soon as it is dropped (`pendingPin`), so it never shows in its old place
  // while the request is in flight. The confirmed conversation replaces it in the same update; a
  // failure drops it, putting the row back.
  const pinTask = Cell.task(async ({ ref, pinned }: PinInput) => {
    try {
      const updated = await pinConversation(ref.device, ref.id, pinned);
      Cell.batch(() => {
        conversationUpdated(ref, updated);
        pendingPin.set(null);
      });
    } catch (error) {
      pendingPin.set(null);
      throw error;
    }
  });

  // Drop targets stay up for the whole drag, wherever the pointer is, so the sidebar does not
  // shift as the pointer crosses into the workspace and back. One banner serves both directions:
  // "Drop here to pin" for an unpinned chat, "Drop here to unpin" for a pinned one.
  const draggingUnpinned = Cell.derived(() => dragging.get()?.pinned === false);
  const dropBannerUnpins = Cell.derived(() => dragging.get()?.pinned === true);
  const showDropBanner = Cell.derived(
    () =>
      dropBannerUnpins.get() ||
      (draggingUnpinned.get() && (!hasPinnedGroup.get() || !pinnedVisible.get())),
  );
  const isOverDropBanner = Cell.derived(
    () => overZone.get() === (dropBannerUnpins.get() ? "unpin" : "pin"),
  );
  const showPinnedGroupTarget = Cell.derived(
    () => draggingUnpinned.get() && hasPinnedGroup.get() && pinnedVisible.get(),
  );
  const isOverPin = Cell.derived(() => overZone.get() === "pin");
  const isDraggingAny = Cell.derived(() => dragging.get() !== null);
  const pinError = Cell.derived(() => pinTask.error.get()?.message ?? null);

  const clearBannerHover = () => {
    pointerOverDropBanner = false;
  };

  hasPinnedGroup.listen((has) => {
    if (!has) pointerOverPinnedGroup = false;
  });

  /** Called when the preview's return transition ends or is interrupted. */
  const finishReturn = () => {
    if (dragging.peek() !== null) return;
    Cell.batch(() => {
      floating.set(null);
      hiddenKey.set(null);
    });
  };

  const isPinnedSectionInView = () => {
    const count = pinnedCount.peek();
    if (count <= 0) return false;
    const pinnedHeight = PINNED_HEADING_HEIGHT_PX + count * PINNED_ROW_HEIGHT_PX;
    return historyScrollTop < pinnedHeight - PINNED_VISIBLE_SLACK_PX;
  };

  const resolvePinZone = (current: DraggedItem): DropZone | null => {
    if (!current.pinned) {
      if (!hasPinnedGroup.peek() || !pinnedVisible.peek()) {
        return pointerOverDropBanner ? "pin" : null;
      }
      return pointerOverPinnedGroup ? "pin" : null;
    }
    if (pointerOverDropBanner) return "unpin";
    if (pointerOverHistoryScroll && !pointerOverPinnedGroup) return "unpin";
    return null;
  };

  const hitTestSnap = (
    x: number,
    workspaceLeft: number,
    workspaceW: number,
    current: DraggedItem,
  ): SnapTarget | null => {
    if (current.kind !== "conversation") return null;

    const split = activeSplit.peek();
    const draggedKey = refKey(current.ref);

    if (split !== null) {
      if (split.refs.length >= MAX_SPLIT_PANES) return null;
      if (split.refs.some((existing) => refKey(existing) === draggedKey)) return null;
      const ratio = workspaceW > 0 ? (x - workspaceLeft) / workspaceW : 0.5;
      const total = split.refs.length + 1;
      const slot = Math.min(total - 1, Math.max(0, Math.floor(ratio * total)));
      return { kind: "snap", slot, total };
    }

    const openRef = routeSelected.peek();
    if (openRef === null) {
      // Dropping onto blank New Chat opens the dragged chat solo — never splits with New Chat.
      return { kind: "open" };
    }
    if (refKey(openRef) === draggedKey) return null;
    const midX = workspaceLeft + workspaceW / 2;
    return { kind: "snap", slot: x < midX ? 0 : 1, total: 2 };
  };

  const evaluatePointer = (x: number, y: number) => {
    lastPointerX = x;
    lastPointerY = y;
    const current = dragging.peek();
    if (current === null) return;
    const viewW = windowWidth.peek();
    const viewH = windowHeight.peek();
    const inViewportY = y >= 0 && y <= viewH;
    const sidebarRight = sidebarIsOpen.peek() ? effectiveSidebarWidth.peek() : 0;
    const workspaceLeft = dockedSidebarWidth.peek();
    const workspaceW = Math.max(0, viewW - workspaceLeft);
    const inSidebar = inViewportY && x >= 0 && x <= sidebarRight;
    const inWorkspace =
      current.kind === "conversation" &&
      workspaceMounts > 0 &&
      !inSidebar &&
      inViewportY &&
      x >= workspaceLeft &&
      x <= viewW;

    if (inWorkspace) {
      const nextSnap = hitTestSnap(x, workspaceLeft, workspaceW, current);
      Cell.batch(() => {
        if (overZone.peek() !== null) overZone.set(null);
        snapTarget.set(nextSnap);
      });
      return;
    }

    const nextZone = resolvePinZone(current);
    Cell.batch(() => {
      if (snapTarget.peek() !== null) snapTarget.set(null);
      if (overZone.peek() !== nextZone) overZone.set(nextZone);
    });
  };

  const refreshActiveZone = () => {
    if (active !== null) evaluatePointer(lastPointerX, lastPointerY);
  };

  /** Register the chat workspace as a drop area; call the returned function on unmount. */
  const mountWorkspace = () => {
    workspaceMounts += 1;
    refreshActiveZone();
    return () => {
      workspaceMounts = Math.max(0, workspaceMounts - 1);
      refreshActiveZone();
    };
  };

  const setHistoryScrollTop = (scrollTop: number) => {
    historyScrollTop = scrollTop;
  };
  const onHistoryScrollEnter = () => {
    pointerOverHistoryScroll = true;
    refreshActiveZone();
  };
  const onHistoryScrollLeave = () => {
    pointerOverHistoryScroll = false;
    refreshActiveZone();
  };
  const onPinnedGroupEnter = () => {
    pointerOverPinnedGroup = true;
    refreshActiveZone();
  };
  const onPinnedGroupLeave = () => {
    pointerOverPinnedGroup = false;
    refreshActiveZone();
  };
  const onDropBannerEnter = () => {
    pointerOverDropBanner = true;
    refreshActiveZone();
  };
  const onDropBannerLeave = () => {
    pointerOverDropBanner = false;
    refreshActiveZone();
  };

  const cancelDrag = (animate: boolean) => {
    pending = null;
    const ended = active;
    active = null;
    clearBannerHover();
    const preview = floating.peek();
    Cell.batch(() => {
      overZone.set(null);
      snapTarget.set(null);
      dragging.set(null);
    });

    if (ended === null || preview === null) {
      finishReturn();
      return;
    }
    if (!animate || prefersReducedMotion.peek()) {
      finishReturn();
      return;
    }
    if (Math.hypot(preview.dx, preview.dy) < 1) {
      finishReturn();
      return;
    }
    floating.set({ ...preview, dx: 0, dy: 0, returning: true });
  };

  const onRowPointerDown = (row: ConversationRow, selected: boolean, event: PointerEvent) => {
    if (event.button !== 0 || !event.isPrimary || event.pointerType === "touch") return;
    if (floating.peek()?.returning) finishReturn();
    pending = {
      kind: "conversation",
      pointerId: event.pointerId,
      row,
      selected,
      startX: event.clientX,
      startY: event.clientY,
    };
  };

  const onSplitPointerDown = (
    group: SplitGroup,
    title: string,
    subtitle: string,
    selected: boolean,
    event: PointerEvent,
  ) => {
    if (event.button !== 0 || !event.isPrimary || event.pointerType === "touch") return;
    if (floating.peek()?.returning) finishReturn();
    pending = {
      kind: "split",
      pointerId: event.pointerId,
      group,
      title,
      subtitle,
      selected,
      startX: event.clientX,
      startY: event.clientY,
    };
  };

  useWindowEventListener("pointermove", (event) => {
    if (active !== null) {
      if (event.pointerId !== active.pointerId) return;
      const preview = floating.peek();
      if (preview !== null) {
        floating.set({
          ...preview,
          dx: event.clientX - active.startX,
          dy: event.clientY - active.startY,
        });
      }
      evaluatePointer(event.clientX, event.clientY);
      return;
    }
    if (pending === null || event.pointerId !== pending.pointerId) return;
    const moved = Math.hypot(event.clientX - pending.startX, event.clientY - pending.startY);
    if (moved < DRAG_THRESHOLD_PX) return;

    const press = pending;
    pending = null;
    active = { pointerId: press.pointerId, startX: press.startX, startY: press.startY };
    const dx = event.clientX - press.startX;
    const dy = event.clientY - press.startY;

    const nextItem: DraggedItem =
      press.kind === "conversation"
        ? {
            kind: "conversation",
            key: press.row.key,
            ref: { device: press.row.device, id: press.row.conversation.id },
            pinned: press.row.conversation.pinnedAt !== null,
          }
        : {
            kind: "split",
            key: splitRowKey(press.group.id),
            splitId: press.group.id,
            paneCount: press.group.refs.length,
            pinned: press.group.pinnedAt !== null,
          };

    const nextFloating: FloatingDrag =
      press.kind === "conversation"
        ? {
            key: press.row.key,
            kind: "conversation",
            title: press.row.conversation.title || "New Chat",
            preview: plainPreview(press.row.conversation.preview ?? ""),
            selected: press.selected,
            dx,
            dy,
            returning: false,
          }
        : {
            key: splitRowKey(press.group.id),
            kind: "split",
            paneCount: press.group.refs.length,
            title: press.title,
            preview: press.subtitle,
            selected: press.selected,
            dx,
            dy,
            returning: false,
          };

    Cell.batch(() => {
      pinTask.error.set(null);
      pinnedVisible.set(isPinnedSectionInView());
      dragging.set(nextItem);
      hiddenKey.set(nextItem.key);
      floating.set(nextFloating);
    });
    evaluatePointer(event.clientX, event.clientY);
  });

  useWindowEventListener("pointerup", (event) => {
    if (pending !== null && event.pointerId === pending.pointerId) {
      pending = null;
      return;
    }
    if (active === null || event.pointerId !== active.pointerId) return;
    suppressClick = true;
    evaluatePointer(event.clientX, event.clientY);
    const current = dragging.peek();
    const target = snapTarget.peek();
    const zone = overZone.peek();

    if (current !== null && target !== null && current.kind === "conversation") {
      active = null;
      clearBannerHover();
      Cell.batch(() => {
        overZone.set(null);
        snapTarget.set(null);
        dragging.set(null);
        floating.set(null);
        hiddenKey.set(null);
      });
      onSnapDrop(current.ref, target);
      return;
    }

    if (current !== null && zone !== null) {
      const nextPinned = zone === "pin";
      const changes = current.pinned !== nextPinned;
      const sendPin = changes && current.kind === "conversation" && !pinTask.pending.peek();
      active = null;
      clearBannerHover();
      // Reveal the row and move it in one update, so it never flashes in its old place.
      Cell.batch(() => {
        overZone.set(null);
        snapTarget.set(null);
        dragging.set(null);
        floating.set(null);
        hiddenKey.set(null);
        if (sendPin) {
          pendingPin.set({
            key: current.key,
            pinnedAt: nextPinned ? new Date().toISOString() : null,
          });
        } else if (changes && current.kind === "split") {
          setSplitPinned(current.splitId, nextPinned);
        }
      });
      if (sendPin && current.kind === "conversation") {
        void pinTask.runWith({ ref: current.ref, pinned: nextPinned });
      }
      return;
    }

    cancelDrag(true);
  });

  useWindowEventListener("pointercancel", (event) => {
    if (pending !== null && event.pointerId === pending.pointerId) {
      pending = null;
    }
    if (active !== null && event.pointerId === active.pointerId) {
      cancelDrag(false);
    }
  });

  useWindowEventListener("keydown", (event) => {
    if (event.key === "Escape" && active !== null) {
      event.preventDefault();
      cancelDrag(true);
    }
  });

  useWindowEventListener("blur", () => {
    pending = null;
    if (active !== null) cancelDrag(false);
  });

  useWindowEventListener(
    "pointerdown",
    () => {
      suppressClick = false;
    },
    { capture: true },
  );

  useWindowEventListener(
    "click",
    (event) => {
      if (!suppressClick) return;
      suppressClick = false;
      event.preventDefault();
      event.stopPropagation();
    },
    { capture: true },
  );

  return {
    dragging,
    hiddenKey,
    floating,
    snapTarget,
    isDraggingAny,
    showDropBanner,
    dropBannerUnpins,
    isOverDropBanner,
    showPinnedGroupTarget,
    isOverPin,
    pinError,
    pendingPin,
    mountWorkspace,
    setHistoryScrollTop,
    onHistoryScrollEnter,
    onHistoryScrollLeave,
    onPinnedGroupEnter,
    onPinnedGroupLeave,
    onDropBannerEnter,
    onDropBannerLeave,
    onRowPointerDown,
    onSplitPointerDown,
    finishReturn,
  };
}
