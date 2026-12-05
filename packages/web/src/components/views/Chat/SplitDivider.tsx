import { Cell } from "retend";

import { equalRatios, splitPaneMinWidth, splitPaneWidths } from "@/scopes/splitChatStore";

import classes from "./Chat.module.css";

const KEYBOARD_NUDGE_PX = 32;

interface SplitDividerProps {
  /** Index of the pane immediately to the right of this divider (1 or 2). */
  rightIndex: Cell<number>;
  /** Total number of panes in the split. */
  paneCount: Cell<number>;
  /** Current stage inline width in pixels from LayoutScope. */
  stageWidth: Cell<number>;
  /** Current pane ratios (live preview or persisted). */
  ratios: Cell<number[]>;
  /** Preview ratios while dragging, or null to restore persisted ratios. */
  onPreviewRatios: (ratios: number[] | null) => void;
  /** Toggle stage-wide resizing state so transitions pause while dragging. */
  onResizingChange: (resizing: boolean) => void;
  /** Persist final ratios to storage. */
  onCommit: (ratios: number[]) => void;
}

interface DragSnapshot {
  pointerId: number;
  startX: number;
  leftIndex: number;
  rightIndex: number;
  widths: number[];
  leftW: number;
  rightW: number;
}

function clampPairRatios(
  widths: number[],
  leftIndex: number,
  rightIndex: number,
  leftW: number,
  rightW: number,
  dx: number,
): number[] | null {
  if (leftIndex < 0 || rightIndex >= widths.length) return null;
  const pairW = leftW + rightW;
  if (pairW <= 0) return null;
  const stageW = widths.reduce((sum, value) => sum + value, 0) + widths.length - 1;
  const minW = Math.min(splitPaneMinWidth(stageW, widths.length), pairW / 2);
  const nextLeft = Math.min(Math.max(leftW + dx, minW), pairW - minW);
  const nextRight = pairW - nextLeft;
  const nextWidths = [...widths];
  nextWidths[leftIndex] = nextLeft;
  nextWidths[rightIndex] = nextRight;
  const total = nextWidths.reduce((sum, value) => sum + value, 0);
  if (total <= 0) return null;
  return nextWidths.map((value) => value / total);
}

function useSplitDividerDrag(props: SplitDividerProps) {
  const { rightIndex, paneCount, stageWidth, ratios, onPreviewRatios, onResizingChange, onCommit } =
    props;
  const dragging = Cell.source(false);
  let snapshot: DragSnapshot | null = null;
  let lastRatios: number[] | null = null;

  const currentPaneWidths = () => {
    const count = paneCount.peek();
    const current = ratios.peek();
    const resolved = current.length === count ? current : equalRatios(count);
    return splitPaneWidths(stageWidth.peek(), resolved);
  };

  const onPointerDown = (event: PointerEvent) => {
    if (event.button !== 0 || !event.isPrimary) return;
    const handle = event.currentTarget as HTMLElement;
    const widths = currentPaneWidths();
    const rightIdx = rightIndex.peek();
    const leftIdx = rightIdx - 1;
    if (leftIdx < 0 || rightIdx >= widths.length) return;
    snapshot = {
      pointerId: event.pointerId,
      startX: event.clientX,
      leftIndex: leftIdx,
      rightIndex: rightIdx,
      widths,
      leftW: widths[leftIdx],
      rightW: widths[rightIdx],
    };
    lastRatios = null;
    handle.setPointerCapture(event.pointerId);
    dragging.set(true);
    onResizingChange(true);
  };

  const onPointerMove = (event: PointerEvent) => {
    if (snapshot === null || event.pointerId !== snapshot.pointerId) return;
    const next = clampPairRatios(
      snapshot.widths,
      snapshot.leftIndex,
      snapshot.rightIndex,
      snapshot.leftW,
      snapshot.rightW,
      event.clientX - snapshot.startX,
    );
    if (next === null) return;
    lastRatios = next;
    onPreviewRatios(next);
  };

  const finishDrag = (event: PointerEvent, commit: boolean) => {
    if (snapshot === null || event.pointerId !== snapshot.pointerId) return;
    const handle = event.currentTarget as HTMLElement;
    if (handle.hasPointerCapture(event.pointerId)) {
      handle.releasePointerCapture(event.pointerId);
    }
    const finalRatios = lastRatios;
    snapshot = null;
    lastRatios = null;
    dragging.set(false);
    onResizingChange(false);
    onPreviewRatios(null);
    if (commit && finalRatios !== null) onCommit(finalRatios);
  };

  const onPointerUp = (event: PointerEvent) => finishDrag(event, true);
  const onPointerCancel = (event: PointerEvent) => finishDrag(event, false);

  const onLostPointerCapture = () => {
    if (snapshot === null) return;
    const finalRatios = lastRatios;
    snapshot = null;
    lastRatios = null;
    dragging.set(false);
    onResizingChange(false);
    onPreviewRatios(null);
    if (finalRatios !== null) onCommit(finalRatios);
  };

  const resetEqual = () => {
    const count = paneCount.peek();
    if (count < 2) return;
    onPreviewRatios(null);
    onCommit(equalRatios(count));
  };

  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key === "Home") {
      event.preventDefault();
      resetEqual();
      return;
    }
    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
    event.preventDefault();
    const widths = currentPaneWidths();
    const rightIdx = rightIndex.peek();
    const leftIdx = rightIdx - 1;
    if (leftIdx < 0 || rightIdx >= widths.length) return;
    const delta = event.key === "ArrowLeft" ? -KEYBOARD_NUDGE_PX : KEYBOARD_NUDGE_PX;
    const next = clampPairRatios(
      widths,
      leftIdx,
      rightIdx,
      widths[leftIdx],
      widths[rightIdx],
      delta,
    );
    if (next !== null) onCommit(next);
  };

  return {
    dragging,
    onPointerDown,
    onPointerMove,
    onPointerUp,
    onPointerCancel,
    onLostPointerCapture,
    resetEqual,
    onKeyDown,
  };
}

/** Draggable vertical separator between adjacent horizontal split panes. */
export function SplitDivider(props: SplitDividerProps) {
  const { rightIndex, paneCount, stageWidth, ratios, onPreviewRatios, onResizingChange, onCommit } =
    props;
  const divider = useSplitDividerDrag({
    rightIndex,
    paneCount,
    stageWidth,
    ratios,
    onPreviewRatios,
    onResizingChange,
    onCommit,
  });

  return (
    <div
      role="separator"
      aria-orientation="vertical"
      aria-label="Resize split panes"
      tabIndex={0}
      data-resizing={divider.dragging}
      class={classes.splitDivider}
      onPointerDown={divider.onPointerDown}
      onPointerMove={divider.onPointerMove}
      onPointerUp={divider.onPointerUp}
      onPointerCancel={divider.onPointerCancel}
      onLostPointerCapture={divider.onLostPointerCapture}
      onDblClick={divider.resetEqual}
      onKeyDown={divider.onKeyDown}
    >
      <span aria-hidden="true" class={classes.splitDividerGrip} />
    </div>
  );
}
