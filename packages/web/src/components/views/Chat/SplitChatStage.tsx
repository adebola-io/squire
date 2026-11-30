import { Cell, For, If } from "retend";

import { refKey, type ConversationRef } from "@/platform/deviceScope";
import { ChatPaneProvider, useChat } from "@/scopes/ChatScope";
import { useLayout } from "@/scopes/LayoutScope";
import {
  MAX_FITTED_SPLIT_PANES,
  SPLIT_PANE_MIN_WIDTH_PX,
  splitPaneMinWidth,
} from "@/scopes/splitChatStore";

import { ChatPane } from "./ChatPane";
import { SplitDivider } from "./SplitDivider";

import classes from "./Chat.module.css";

const PANE_TRANSITION_MS = 360;
const PANE_TRANSITION_EASING = "cubic-bezier(0.16, 1, 0.3, 1)";
/** Key of the pane that uses the root chat scope. It never changes, so that pane never remounts. */
const PRIMARY_PANE = "primary";

interface PaneEntry {
  /** `PRIMARY_PANE`, or the `refKey` of a secondary split pane's conversation. */
  key: string;
  /** The conversation shown; null only for the primary pane on New Chat. */
  ref: ConversationRef | null;
}

interface PaneRectSnapshot {
  left: number;
  width: number;
}

interface StageMotionState {
  stageRef: Cell<HTMLElement | null>;
  isSplit: Cell<boolean>;
  isMobile: Cell<boolean>;
  panes: Cell<PaneEntry[]>;
  paneCount: Cell<number>;
  ratios: Cell<number[]>;
  stageResizing: Cell<boolean>;
  focusedPaneIndex: Cell<number>;
  setFocusedPane: (index: number) => void;
  setPreviewRatios: (ratios: number[] | null) => void;
  setStageResizing: (resizing: boolean) => void;
  commitRatios: (ratios: number[]) => void;
  registerPane: (key: string, element: HTMLElement | null) => void;
  /** Remove the pane at an index; panes follow the split's order. */
  removePane: (index: number) => void;
}

function entryConversation(entry: PaneEntry | undefined) {
  return entry?.ref == null ? null : refKey(entry.ref);
}

function animateEnteringPane(
  paneEl: HTMLElement,
  stageEl: HTMLElement,
  paneCount: number,
  targetRatio: number,
) {
  const stageW = stageEl.getBoundingClientRect().width;
  if (stageW <= 0) return;
  const available = Math.max(0, stageW - Math.max(0, paneCount - 1));
  const targetW = Math.max(
    splitPaneMinWidth(stageW, paneCount),
    Math.round(available * targetRatio),
  );
  const mainEl = paneEl.querySelector<HTMLElement>(":scope > [data-chat-pane-main]");
  if (mainEl !== null) mainEl.style.minInlineSize = `${targetW}px`;

  const animation = paneEl.animate(
    [
      { flex: "0 0 0px", minInlineSize: "0px", opacity: 0 },
      { flex: `0 0 ${targetW}px`, minInlineSize: "0px", opacity: 1 },
    ],
    { duration: PANE_TRANSITION_MS, easing: PANE_TRANSITION_EASING },
  );
  const cleanup = () => {
    if (mainEl !== null) mainEl.style.minInlineSize = "";
  };
  void animation.finished.then(cleanup, cleanup);
}

function animateExpandingSurvivor(
  paneEl: HTMLElement,
  stageEl: HTMLElement,
  previous: PaneRectSnapshot,
) {
  const stageRect = stageEl.getBoundingClientRect();
  if (stageRect.width <= 0) return;
  const offset = Math.max(0, previous.left - stageRect.left);
  if (Math.abs(stageRect.width - previous.width) < 2 && offset < 2) return;

  paneEl.animate(
    [
      {
        flex: `0 0 ${previous.width}px`,
        minInlineSize: "0px",
        marginInlineStart: `${offset}px`,
      },
      {
        flex: `0 0 ${stageRect.width}px`,
        minInlineSize: "0px",
        marginInlineStart: "0px",
      },
    ],
    { duration: PANE_TRANSITION_MS, easing: PANE_TRANSITION_EASING },
  );
}

function useSplitStageState(): StageMotionState {
  const {
    activeSplit,
    selected,
    focusedPaneIndex,
    setFocusedPane,
    setSplitRatios,
    removeFromSplit,
  } = useChat();
  const { prefersReducedMotion, isMobile } = useLayout();
  const stageRef = Cell.source<HTMLElement | null>(null);
  const liveRatios = Cell.source<number[] | null>(null);
  const stageResizing = Cell.source(false);

  const paneElements = new Map<string, HTMLElement>();
  const lastRects = new Map<string, PaneRectSnapshot>();
  let previousEntries: PaneEntry[] = [];
  let enteringKeys = new Set<string>();

  const isSplit = Cell.derived(() => activeSplit.get() !== null);
  // At this level `selected` is the primary pane's conversation (see `useChatState`).
  const panes = Cell.derived((): PaneEntry[] => {
    const split = activeSplit.get();
    const primary = selected.get();
    if (split === null) return [{ key: PRIMARY_PANE, ref: primary }];
    const primaryKey = primary === null ? null : refKey(primary);
    return split.refs.map((ref) => {
      const key = refKey(ref);
      return { key: key === primaryKey ? PRIMARY_PANE : key, ref };
    });
  });
  const paneCount = Cell.derived(() => panes.get().length);
  const ratios = Cell.derived(() => liveRatios.get() ?? activeSplit.get()?.ratios ?? [1]);

  const snapshotPaneRects = () => {
    for (const [key, element] of paneElements) {
      if (!element.isConnected) continue;
      const rect = element.getBoundingClientRect();
      if (rect.width > 0) lastRects.set(key, { left: rect.left, width: rect.width });
    }
  };

  const handlePanesChange = (next: PaneEntry[]) => {
    const previousKeys = new Set(previousEntries.map((entry) => entry.key));
    const growing = previousEntries.length > 0 && next.length > previousEntries.length;
    enteringKeys = growing
      ? new Set(next.filter((entry) => !previousKeys.has(entry.key)).map((entry) => entry.key))
      : new Set();

    // Separating a split leaves the primary pane showing the conversation that was focused, which
    // may have been in another pane: grow it from wherever that conversation was on screen.
    if (next.length === 1 && previousEntries.length > 1 && !prefersReducedMotion.peek()) {
      const target = entryConversation(next[0]);
      const source =
        previousEntries.find((entry) => entryConversation(entry) === target) ?? next[0];
      const previous = lastRects.get(source.key);
      const stageEl = stageRef.peek();
      const paneEl = paneElements.get(PRIMARY_PANE);
      if (previous !== undefined && stageEl !== null && paneEl !== undefined) {
        requestAnimationFrame(() => animateExpandingSurvivor(paneEl, stageEl, previous));
      }
    }

    previousEntries = next;
    requestAnimationFrame(snapshotPaneRects);
  };

  const registerPane = (key: string, element: HTMLElement | null) => {
    if (element === null) {
      paneElements.delete(key);
      lastRects.delete(key);
      return;
    }
    paneElements.set(key, element);
    const rect = element.getBoundingClientRect();
    if (rect.width > 0) lastRects.set(key, { left: rect.left, width: rect.width });

    // Phones show one pane at a time, so a new pane needs no entrance; it scrolls in instead.
    if (enteringKeys.delete(key) && !prefersReducedMotion.peek() && !isMobile.peek()) {
      const stageEl = stageRef.peek();
      if (stageEl !== null) {
        const currentPanes = panes.peek();
        const idx = currentPanes.findIndex((entry) => entry.key === key);
        const currentRatios = ratios.peek();
        const ratio =
          (idx >= 0 ? currentRatios[idx] : undefined) ?? 1 / Math.max(1, currentPanes.length);
        animateEnteringPane(element, stageEl, currentPanes.length, ratio);
      }
    }
  };

  // On a phone the split scrolls one full-width pane at a time: keep the focused one in view.
  const revealFocusedPane = () => {
    if (!isMobile.peek() || !isSplit.peek()) return;
    const entry = panes.peek()[focusedPaneIndex.peek()];
    const element = entry === undefined ? undefined : paneElements.get(entry.key);
    element?.scrollIntoView({ block: "nearest", inline: "start" });
  };

  const setPreviewRatios = (next: number[] | null) => liveRatios.set(next);
  const setStageResizing = (resizing: boolean) => {
    stageResizing.set(resizing);
    if (!resizing) requestAnimationFrame(snapshotPaneRects);
  };
  const commitRatios = (next: number[]) => {
    const current = activeSplit.peek();
    if (current !== null) setSplitRatios(current.id, next);
    requestAnimationFrame(snapshotPaneRects);
  };
  // Seed initial entries without triggering entrance animations on initial load.
  previousEntries = panes.peek();
  panes.listen(handlePanesChange);
  activeSplit.listen(() => {
    if (!stageResizing.peek()) liveRatios.set(null);
  });
  focusedPaneIndex.listen(() => requestAnimationFrame(revealFocusedPane));

  return {
    stageRef,
    isSplit,
    isMobile,
    panes,
    paneCount,
    ratios,
    stageResizing,
    focusedPaneIndex,
    setFocusedPane,
    setPreviewRatios,
    setStageResizing,
    commitRatios,
    registerPane,
    removePane: removeFromSplit,
  };
}

interface SplitPaneSlotProps {
  pane: PaneEntry;
  index: Cell<number>;
  stage: StageMotionState;
}

function SplitPaneSlot(props: SplitPaneSlotProps) {
  const { pane, index, stage } = props;
  const hasDivider = Cell.derived(
    () => stage.isSplit.get() && !stage.isMobile.get() && index.get() > 0,
  );
  const focused = Cell.derived(
    () => !stage.isSplit.get() || stage.focusedPaneIndex.get() === index.get(),
  );
  const flexGrow = Cell.derived(() => {
    if (!stage.isSplit.get()) return "100";
    const current = stage.ratios.get();
    const count = stage.paneCount.get();
    const share = current[index.get()] ?? (count > 0 ? 1 / count : 1);
    // Keep every flex-grow >= 1 so surviving panes continuously fill remaining space while an
    // entering pane animates from 0px to its target width (flexbox underfills when sum < 1).
    return String(Math.max(1, share * 100));
  });

  // The primary pane reads the root chat scope; a secondary split pane gets its own. A pane's key
  // fixes which it is, so this is decided once.
  const paneConversation = pane.key === PRIMARY_PANE ? null : pane.ref;
  const first = Cell.derived(() => index.get() === 0);
  const handleActivate = () => stage.setFocusedPane(index.peek());
  const handleElement = (element: HTMLElement | null) => stage.registerPane(pane.key, element);
  const handleRemove = () => stage.removePane(index.peek());

  return (
    <>
      {If(hasDivider, () => (
        <SplitDivider
          rightIndex={index}
          paneCount={stage.paneCount}
          onPreviewRatios={stage.setPreviewRatios}
          onResizingChange={stage.setStageResizing}
          onCommit={stage.commitRatios}
        />
      ))}
      <ChatPaneProvider conversation={paneConversation} focused={focused}>
        <ChatPane
          showHeader={stage.isSplit}
          first={first}
          flexGrow={flexGrow}
          onPaneElement={handleElement}
          onActivate={handleActivate}
          onRemoveFromSplit={handleRemove}
        />
      </ChatPaneProvider>
    </>
  );
}

/**
 * Unified horizontal conversation stage for New Chat and 1 to `MAX_SPLIT_PANES` open chats. The
 * primary pane keeps one key through every route change, so switching chats, sending a first
 * message, and adding or removing panes keep its DOM and composer instead of remounting it;
 * secondary split panes are keyed by conversation.
 */
export function SplitChatStage() {
  const stage = useSplitStageState();
  // Up to MAX_FITTED_SPLIT_PANES panes shrink to share the stage (minus its 1px dividers); past
  // that each keeps SPLIT_PANE_MIN_WIDTH_PX and the stage scrolls. Matches `splitPaneMinWidth`.
  const paneFit = Cell.derived(() => {
    const count = stage.panes.get().length;
    if (count <= 1 || count > MAX_FITTED_SPLIT_PANES) return "var(--split-pane-min)";
    return `calc((100% - ${count - 1}px) / ${count})`;
  });
  const stageStyle = {
    "--split-pane-min": `${SPLIT_PANE_MIN_WIDTH_PX}px`,
    "--split-pane-fit": paneFit,
  };

  return (
    <div
      ref={stage.stageRef}
      data-split={stage.isSplit}
      data-mobile={stage.isMobile}
      data-resizing={stage.stageResizing}
      class={classes.splitStage}
      style={stageStyle}
    >
      {For(
        stage.panes,
        (pane, index) => (
          <SplitPaneSlot pane={pane} index={index} stage={stage} />
        ),
        { key: "key" },
      )}
    </div>
  );
}
