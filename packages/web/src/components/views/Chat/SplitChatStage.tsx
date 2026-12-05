import { Cell, For, If, type SourceCell } from "retend";

import { refKey, type ConversationRef } from "@/platform/deviceScope";
import { ChatPaneProvider, useChat } from "@/scopes/ChatScope";
import { useLayout } from "@/scopes/LayoutScope";
import {
  MAX_FITTED_SPLIT_PANES,
  SPLIT_PANE_MIN_WIDTH_PX,
  splitPaneMinWidth,
  splitPaneWidths,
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

interface PaneGeometrySnapshot {
  offset: number;
  width: number;
}

interface StageMotionState {
  stageWidth: Cell<number>;
  paneWidths: Cell<number[]>;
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
  registerPane: (
    key: string,
    element: HTMLElement | null,
    mainMinWidth: SourceCell<string | undefined>,
  ) => void;
  /** Remove the pane at an index; panes follow the split's order. */
  removePane: (index: number) => void;
}

function entryConversation(entry: PaneEntry | undefined) {
  return entry?.ref == null ? null : refKey(entry.ref);
}

function animateEnteringPane(
  paneEl: HTMLElement,
  mainMinWidth: SourceCell<string | undefined>,
  stageW: number,
  paneCount: number,
  targetRatio: number,
) {
  if (stageW <= 0) return;
  const available = Math.max(0, stageW - Math.max(0, paneCount - 1));
  const targetW = Math.max(
    splitPaneMinWidth(stageW, paneCount),
    Math.round(available * targetRatio),
  );
  mainMinWidth.set(`${targetW}px`);

  const animation = paneEl.animate(
    [
      { flex: "0 0 0px", minInlineSize: "0px", opacity: 0 },
      { flex: `0 0 ${targetW}px`, minInlineSize: "0px", opacity: 1 },
    ],
    { duration: PANE_TRANSITION_MS, easing: PANE_TRANSITION_EASING },
  );
  const cleanup = () => {
    mainMinWidth.set(undefined);
  };
  void animation.finished.then(cleanup, cleanup);
}

function animateExpandingSurvivor(
  paneEl: HTMLElement,
  stageW: number,
  previous: PaneGeometrySnapshot,
) {
  if (stageW <= 0) return;
  const offset = Math.max(0, previous.offset);
  if (Math.abs(stageW - previous.width) < 2 && offset < 2) return;

  paneEl.animate(
    [
      {
        flex: `0 0 ${previous.width}px`,
        minInlineSize: "0px",
        marginInlineStart: `${offset}px`,
      },
      {
        flex: `0 0 ${stageW}px`,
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
  const { stageWidth, prefersReducedMotion, isMobile } = useLayout();
  const liveRatios = Cell.source<number[] | null>(null);
  const stageResizing = Cell.source(false);

  const paneElements = new Map<string, HTMLElement>();
  const lastGeometry = new Map<string, PaneGeometrySnapshot>();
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
  // Phones and touch devices show each split pane at the full stage width (see `.splitStage`
  // `[data-mobile]` CSS), so ratios only apply side by side.
  const paneWidths = Cell.derived(() => {
    const width = stageWidth.get();
    if (isMobile.get()) return Array.from({ length: paneCount.get() }, () => width);
    return splitPaneWidths(width, ratios.get());
  });

  const recordPaneGeometry = (entries: PaneEntry[], currentRatios: number[], width: number) => {
    lastGeometry.clear();
    if (entries.length === 0 || width <= 0) return;
    const widths = splitPaneWidths(width, currentRatios);
    let offset = 0;
    for (let i = 0; i < entries.length; i += 1) {
      const paneW = widths[i] ?? 0;
      if (paneW > 0) lastGeometry.set(entries[i].key, { offset, width: paneW });
      offset += paneW + 1;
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
      const previous = lastGeometry.get(source.key);
      const paneEl = paneElements.get(PRIMARY_PANE);
      const currentStageW = stageWidth.peek();
      if (previous !== undefined && paneEl !== undefined) {
        requestAnimationFrame(() => animateExpandingSurvivor(paneEl, currentStageW, previous));
      }
    }

    previousEntries = next;
    recordPaneGeometry(next, ratios.peek(), stageWidth.peek());
  };

  const registerPane = (
    key: string,
    element: HTMLElement | null,
    mainMinWidth: SourceCell<string | undefined>,
  ) => {
    if (element === null) {
      paneElements.delete(key);
      return;
    }
    paneElements.set(key, element);

    // Phones show one pane at a time, so a new pane needs no entrance; it scrolls in instead.
    if (enteringKeys.delete(key) && !prefersReducedMotion.peek() && !isMobile.peek()) {
      const currentPanes = panes.peek();
      const idx = currentPanes.findIndex((entry) => entry.key === key);
      const currentRatios = ratios.peek();
      const ratio =
        (idx >= 0 ? currentRatios[idx] : undefined) ?? 1 / Math.max(1, currentPanes.length);
      animateEnteringPane(element, mainMinWidth, stageWidth.peek(), currentPanes.length, ratio);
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
    if (!resizing) recordPaneGeometry(panes.peek(), ratios.peek(), stageWidth.peek());
  };
  const commitRatios = (next: number[]) => {
    const current = activeSplit.peek();
    if (current !== null) setSplitRatios(current.id, next);
    recordPaneGeometry(panes.peek(), next, stageWidth.peek());
  };
  // Seed initial entries without triggering entrance animations on initial load.
  previousEntries = panes.peek();
  recordPaneGeometry(previousEntries, ratios.peek(), stageWidth.peek());
  panes.listen(handlePanesChange);
  const panesSettled = () => {
    const current = panes.peek();
    return (
      current.length === previousEntries.length &&
      current.every((entry, i) => entry.key === previousEntries[i]?.key)
    );
  };
  ratios.listen((next) => {
    if (previousEntries.length > 1 && panesSettled()) {
      recordPaneGeometry(previousEntries, next, stageWidth.peek());
    }
  });
  stageWidth.listen((width) => {
    if (previousEntries.length > 1 && panesSettled()) {
      recordPaneGeometry(previousEntries, ratios.peek(), width);
    }
  });
  activeSplit.listen(() => {
    if (!stageResizing.peek()) liveRatios.set(null);
  });
  focusedPaneIndex.listen(() => requestAnimationFrame(revealFocusedPane));

  return {
    stageWidth,
    paneWidths,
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
  const mainMinWidth = Cell.source<string | undefined>(undefined);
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
  const paneWidth = Cell.derived(
    () => stage.paneWidths.get()[index.get()] ?? stage.stageWidth.get(),
  );

  // The primary pane reads the root chat scope; a secondary split pane gets its own. A pane's key
  // fixes which it is, so this is decided once.
  const paneConversation = pane.key === PRIMARY_PANE ? null : pane.ref;
  const first = Cell.derived(() => index.get() === 0);
  const handleActivate = () => stage.setFocusedPane(index.peek());
  const handleElement = (element: HTMLElement | null) =>
    stage.registerPane(pane.key, element, mainMinWidth);
  const handleRemove = () => stage.removePane(index.peek());

  return (
    <>
      {If(hasDivider, () => (
        <SplitDivider
          rightIndex={index}
          paneCount={stage.paneCount}
          stageWidth={stage.stageWidth}
          ratios={stage.ratios}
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
          paneWidth={paneWidth}
          mainMinWidth={mainMinWidth}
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
