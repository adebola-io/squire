import { Cell } from "retend";
import { useWindowEventListener } from "retend-utils/hooks";

import { pinConversation } from "@/platform/desktopClient";
import type { DesktopConversation } from "@/platform/desktopEvents";
import { refKey, type ConversationRef } from "@/platform/deviceScope";
import type { ConversationRow } from "@/scopes/conversationSync";
import { MAX_SPLIT_PANES, type SplitGroup } from "@/scopes/splitChatStore";

import { plainPreview } from "./chatModel";

const DRAG_THRESHOLD_PX = 6;
const RETURN_FALLBACK_MS = 420;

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
  x: number;
  y: number;
  width: number;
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
      element: HTMLElement;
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
      element: HTMLElement;
      selected: boolean;
      startX: number;
      startY: number;
    };

interface ActiveDrag {
  pointerId: number;
  element: HTMLElement;
  grabX: number;
  grabY: number;
  width: number;
}

interface PinInput {
  ref: ConversationRef;
  pinned: boolean;
}

export interface ChatDragOptions {
  hasPinnedGroup: Cell<boolean>;
  /** Currently open single conversation, or null on New Chat / split route. */
  routeSelected: Cell<ConversationRef | null>;
  /** Currently open split group, or null when not on a split route. */
  activeSplit: Cell<SplitGroup | null>;
  conversationUpdated: (ref: ConversationRef, updated: DesktopConversation) => void;
  setSplitPinned: (splitId: string, pinned: boolean) => void;
  onSnapDrop: (ref: ConversationRef, target: SnapTarget) => void;
}

export type ChatDragController = ReturnType<typeof useChatDrag>;

function pointInRect(x: number, y: number, rect: DOMRect | undefined) {
  return (
    rect !== undefined && x >= rect.left && x <= rect.right && y >= rect.top && y <= rect.bottom
  );
}

function isPinnedGroupVisible(scrollEl: HTMLElement | null, pinnedEl: HTMLElement | null) {
  if (scrollEl === null || pinnedEl === null) return false;
  const scrollRect = scrollEl.getBoundingClientRect();
  const pinnedRect = pinnedEl.getBoundingClientRect();
  return pinnedRect.bottom > scrollRect.top + 24 && pinnedRect.top < scrollRect.bottom;
}

function prefersReducedMotion() {
  return (
    typeof window !== "undefined" && window.matchMedia("(prefers-reduced-motion: reduce)").matches
  );
}

function splitRowKey(splitId: string) {
  return `split:${splitId}`;
}

/** Pointer-event drag state for the chat sidebar: drag a chat or split row to pin or unpin it,
 * or drag a chat into the workspace to open it or snap it into a split. */
export function useChatDrag(options: ChatDragOptions) {
  const {
    hasPinnedGroup,
    routeSelected,
    activeSplit,
    conversationUpdated,
    setSplitPinned,
    onSnapDrop,
  } = options;

  const dragging = Cell.source<DraggedItem | null>(null);
  const hiddenKey = Cell.source<string | null>(null);
  const floating = Cell.source<FloatingDrag | null>(null);
  const overZone = Cell.source<DropZone | null>(null);
  const snapTarget = Cell.source<SnapTarget | null>(null);
  const isOverWorkspace = Cell.source(false);
  const pinnedVisible = Cell.source(false);

  const sidebarRef = Cell.source<HTMLElement | null>(null);
  const workspaceRef = Cell.source<HTMLElement | null>(null);
  const scrollRef = Cell.source<HTMLElement | null>(null);
  const pinnedRef = Cell.source<HTMLElement | null>(null);
  const pinBannerRef = Cell.source<HTMLElement | null>(null);
  const unpinBannerRef = Cell.source<HTMLElement | null>(null);

  let pending: PendingPress | null = null;
  let active: ActiveDrag | null = null;
  let suppressClick = false;
  let suppressTimer: ReturnType<typeof setTimeout> | undefined;
  let returnTimer: ReturnType<typeof setTimeout> | undefined;
  let returnFrame: number | undefined;

  const pinTask = Cell.task(async ({ ref, pinned }: PinInput) => {
    const updated = await pinConversation(ref.device, ref.id, pinned);
    conversationUpdated(ref, updated);
  });

  const draggingUnpinned = Cell.derived(
    () => dragging.get()?.pinned === false && !isOverWorkspace.get(),
  );
  const draggingPinned = Cell.derived(
    () => dragging.get()?.pinned === true && !isOverWorkspace.get(),
  );
  const showPinBanner = Cell.derived(
    () => draggingUnpinned.get() && (!hasPinnedGroup.get() || !pinnedVisible.get()),
  );
  const showPinnedGroupTarget = Cell.derived(
    () => draggingUnpinned.get() && hasPinnedGroup.get() && pinnedVisible.get(),
  );
  const showUnpinBanner = draggingPinned;
  const isOverPin = Cell.derived(() => overZone.get() === "pin");
  const isOverUnpin = Cell.derived(() => overZone.get() === "unpin");
  const isDraggingAny = Cell.derived(() => dragging.get() !== null);
  const pinError = Cell.derived(() => pinTask.error.get()?.message ?? null);

  const clearReturnTimers = () => {
    if (returnFrame !== undefined) {
      cancelAnimationFrame(returnFrame);
      returnFrame = undefined;
    }
    if (returnTimer !== undefined) {
      clearTimeout(returnTimer);
      returnTimer = undefined;
    }
  };

  const finishReturn = () => {
    clearReturnTimers();
    if (dragging.peek() !== null) return;
    Cell.batch(() => {
      floating.set(null);
      hiddenKey.set(null);
    });
  };

  const suppressNextClick = () => {
    suppressClick = true;
    clearTimeout(suppressTimer);
    suppressTimer = setTimeout(() => {
      suppressClick = false;
    }, 0);
  };

  const hitTestPinZone = (x: number, y: number, current: DraggedItem): DropZone | null => {
    if (!current.pinned) {
      if (!hasPinnedGroup.peek() || !pinnedVisible.peek()) {
        return pointInRect(x, y, pinBannerRef.peek()?.getBoundingClientRect()) ? "pin" : null;
      }
      return pointInRect(x, y, pinnedRef.peek()?.getBoundingClientRect()) ? "pin" : null;
    }
    if (pointInRect(x, y, unpinBannerRef.peek()?.getBoundingClientRect())) {
      return "unpin";
    }
    const scrollRect = scrollRef.peek()?.getBoundingClientRect();
    const pinnedRect = pinnedRef.peek()?.getBoundingClientRect();
    if (pointInRect(x, y, scrollRect) && pinnedRect !== undefined && y > pinnedRect.bottom) {
      return "unpin";
    }
    return null;
  };

  const hitTestSnap = (x: number, y: number, current: DraggedItem): SnapTarget | null => {
    if (current.kind !== "conversation") return null;
    const workspaceRect = workspaceRef.peek()?.getBoundingClientRect();
    if (!pointInRect(x, y, workspaceRect) || workspaceRect === undefined) return null;

    const split = activeSplit.peek();
    const draggedKey = refKey(current.ref);

    if (split !== null) {
      if (split.refs.length >= MAX_SPLIT_PANES) return null;
      if (split.refs.some((existing) => refKey(existing) === draggedKey)) return null;
      const ratio = workspaceRect.width > 0 ? (x - workspaceRect.left) / workspaceRect.width : 0.5;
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
    const midX = workspaceRect.left + workspaceRect.width / 2;
    return { kind: "snap", slot: x < midX ? 0 : 1, total: 2 };
  };

  const evaluatePointer = (x: number, y: number) => {
    const current = dragging.peek();
    if (current === null) return;
    const sidebarRect = sidebarRef.peek()?.getBoundingClientRect();
    const workspaceRect = workspaceRef.peek()?.getBoundingClientRect();
    const inSidebar = pointInRect(x, y, sidebarRect);
    const inWorkspace =
      current.kind === "conversation" && !inSidebar && pointInRect(x, y, workspaceRect);

    if (inWorkspace) {
      const nextSnap = hitTestSnap(x, y, current);
      Cell.batch(() => {
        if (!isOverWorkspace.peek()) isOverWorkspace.set(true);
        if (overZone.peek() !== null) overZone.set(null);
        snapTarget.set(nextSnap);
      });
      return;
    }

    const nextZone = hitTestPinZone(x, y, current);
    Cell.batch(() => {
      if (isOverWorkspace.peek()) isOverWorkspace.set(false);
      if (snapTarget.peek() !== null) snapTarget.set(null);
      if (overZone.peek() !== nextZone) overZone.set(nextZone);
    });
  };

  const cancelDrag = (animate: boolean) => {
    pending = null;
    const ended = active;
    active = null;
    const preview = floating.peek();
    Cell.batch(() => {
      overZone.set(null);
      snapTarget.set(null);
      isOverWorkspace.set(false);
      dragging.set(null);
    });

    if (ended === null || preview === null) {
      finishReturn();
      return;
    }
    if (!animate || prefersReducedMotion() || !ended.element.isConnected) {
      finishReturn();
      return;
    }
    const slot = ended.element.getBoundingClientRect();
    if (Math.hypot(slot.left - preview.x, slot.top - preview.y) < 1) {
      finishReturn();
      return;
    }
    // Enable the return transition at the release point first, then glide to the slot on the next
    // frame so the browser always animates the full return instead of jumping.
    clearReturnTimers();
    floating.set({
      ...preview,
      returning: true,
    });
    returnFrame = requestAnimationFrame(() => {
      returnFrame = undefined;
      const current = floating.peek();
      if (current === null || !current.returning) return;
      const target = ended.element.isConnected ? ended.element.getBoundingClientRect() : slot;
      floating.set({
        ...current,
        x: target.left,
        y: target.top,
        width: target.width,
        returning: true,
      });
    });
    returnTimer = setTimeout(finishReturn, RETURN_FALLBACK_MS);
  };

  const onRowPointerDown = (row: ConversationRow, selected: boolean, event: PointerEvent) => {
    if (event.button !== 0 || !event.isPrimary || event.pointerType === "touch") return;
    if (floating.peek()?.returning) finishReturn();
    pending = {
      kind: "conversation",
      pointerId: event.pointerId,
      row,
      element: event.currentTarget as HTMLElement,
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
      element: event.currentTarget as HTMLElement,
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
          x: event.clientX - active.grabX,
          y: event.clientY - active.grabY,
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
    const rect = press.element.getBoundingClientRect();
    const grabX = press.startX - rect.left;
    const grabY = press.startY - rect.top;
    active = {
      pointerId: press.pointerId,
      element: press.element,
      grabX,
      grabY,
      width: rect.width,
    };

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
            x: event.clientX - grabX,
            y: event.clientY - grabY,
            width: rect.width,
            returning: false,
          }
        : {
            key: splitRowKey(press.group.id),
            kind: "split",
            paneCount: press.group.refs.length,
            title: press.title,
            preview: press.subtitle,
            selected: press.selected,
            x: event.clientX - grabX,
            y: event.clientY - grabY,
            width: rect.width,
            returning: false,
          };

    Cell.batch(() => {
      pinTask.error.set(null);
      pinnedVisible.set(isPinnedGroupVisible(scrollRef.peek(), pinnedRef.peek()));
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
    suppressNextClick();
    evaluatePointer(event.clientX, event.clientY);
    const current = dragging.peek();
    const target = snapTarget.peek();
    const zone = overZone.peek();

    if (current !== null && target !== null && current.kind === "conversation") {
      active = null;
      Cell.batch(() => {
        overZone.set(null);
        snapTarget.set(null);
        isOverWorkspace.set(false);
        dragging.set(null);
        floating.set(null);
        hiddenKey.set(null);
      });
      onSnapDrop(current.ref, target);
      return;
    }

    if (current !== null && zone !== null) {
      const nextPinned = zone === "pin";
      active = null;
      Cell.batch(() => {
        overZone.set(null);
        snapTarget.set(null);
        isOverWorkspace.set(false);
        dragging.set(null);
        floating.set(null);
        hiddenKey.set(null);
      });
      if (current.kind === "conversation") {
        if (current.pinned !== nextPinned && !pinTask.pending.get()) {
          void pinTask.runWith({ ref: current.ref, pinned: nextPinned });
        }
      } else if (current.pinned !== nextPinned) {
        setSplitPinned(current.splitId, nextPinned);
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
    isOverWorkspace,
    isDraggingAny,
    sidebarRef,
    workspaceRef,
    scrollRef,
    pinnedRef,
    pinBannerRef,
    unpinBannerRef,
    showPinBanner,
    showPinnedGroupTarget,
    showUnpinBanner,
    isOverPin,
    isOverUnpin,
    pinError,
    onRowPointerDown,
    onSplitPointerDown,
    finishReturn,
  };
}
