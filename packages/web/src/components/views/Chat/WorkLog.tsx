import { Cell, For, If, onConnected } from "retend";
import { useDocumentVisibility, useIntersectionObserver } from "retend-utils/hooks";
import { FadeScroll } from "squire-ui";

import { useLayout } from "@/scopes/LayoutScope";

import { WorkLogGrowthScope, type GrowingRows } from "./workLogGrowth";
import { attachLogMotion } from "./workLogMotion";
import type { InlineWorkState, LogEntry } from "./workLogState";
import { LogStepItem } from "./WorkLogStep";

import classes from "./WorkLog.module.css";

interface InlineWorkProps {
  work: InlineWorkState;
  open: Cell<boolean>;
}

interface LogSlotProps {
  initial: LogEntry;
  index: Cell<number>;
  entries: Cell<LogEntry[]>;
  loadingEarlier: Cell<boolean>;
  onShowEarlier: () => void;
}

/** Preserve tool rows across status and duration updates. */
function LogSlot(props: LogSlotProps) {
  const { initial, index, entries, loadingEarlier, onShowEarlier } = props;
  const current = Cell.derived(() => {
    const next = entries.get()[index.get()];
    return next?.key === initial.key ? next : initial;
  });
  return (
    <LogStepItem entry={current} loadingEarlier={loadingEarlier} onShowEarlier={onShowEarlier} />
  );
}

/** Collapsible execution log. */
export function InlineWork(props: InlineWorkProps) {
  const { work, open } = props;
  const { entries, executing, showEarlier, loadingEarlier } = work;
  const { prefersReducedMotion } = useLayout();
  const visibility = useDocumentVisibility();
  const growingRows: GrowingRows = new Set();
  // Latch: the log stays mounted after its first open so the disclosure can animate shut.
  const everOpened = Cell.source(open.get());
  const scrollerRef = Cell.source<HTMLElement | null>(null);
  const sentinelRef = Cell.source<HTMLElement | null>(null);
  const listRef = Cell.source<HTMLElement | null>(null);
  const snappable = Cell.source(true);
  const hidden = Cell.derived(() => !open.get());
  const snap = Cell.derived(() => String(snappable.get()));

  open.listen((expanded) => {
    if (expanded) everOpened.set(true);
  });

  onConnected(scrollerRef, (scroller) => {
    const frame = requestAnimationFrame(() => {
      scroller.scrollTop = scroller.scrollHeight;
    });
    return () => cancelAnimationFrame(frame);
  });

  // New steps rise in; while following the end, earlier steps glide up to make room.
  onConnected(listRef, (list) => {
    const scroller = scrollerRef.get();
    if (scroller === null) return;
    return attachLogMotion({
      scroller,
      list,
      following: () => snappable.get(),
      visible: () => open.get(),
      isGrowing: () => growingRows.size > 0,
      reducedMotion: () => prefersReducedMotion.peek(),
      documentHidden: () => visibility.peek() !== "visible",
      onVisibilityReturn: (listener) =>
        visibility.listen((state) => {
          if (state === "visible") listener();
        }),
    });
  });

  useIntersectionObserver(
    sentinelRef,
    ([entry]) => {
      snappable.set(entry.isIntersecting);
    },
    () => ({ root: scrollerRef.get(), threshold: 0 }),
  );

  return (
    <WorkLogGrowthScope.Provider value={growingRows}>
      <section class={classes.inlineWork}>
        <div data-open={open} class={classes.logDisclosure}>
          <div inert={hidden} class={classes.logDisclosureInner}>
            {If(everOpened, () => (
              <FadeScroll ref={scrollerRef} data-snap={snap} class={classes.logScroll}>
                <div class={classes.logContent}>
                  <ol
                    ref={listRef}
                    data-executing={executing}
                    aria-label="Execution log"
                    class={classes.steps}
                  >
                    {For(
                      entries,
                      (entry, index) => (
                        <LogSlot
                          initial={entry}
                          index={index}
                          entries={entries}
                          loadingEarlier={loadingEarlier}
                          onShowEarlier={showEarlier}
                        />
                      ),
                      { key: "key" },
                    )}
                  </ol>
                </div>
                <div ref={sentinelRef} class={classes.logSentinel} />
              </FadeScroll>
            ))}
          </div>
        </div>
      </section>
    </WorkLogGrowthScope.Provider>
  );
}
