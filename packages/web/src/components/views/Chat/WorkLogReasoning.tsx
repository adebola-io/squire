import { Cell, onSetup } from "retend";
import {
  useDocumentVisibility,
  useIntersectionObserver,
  useResizeObserver,
} from "retend-utils/hooks";

import { getConversationMessageParts } from "@/platform/desktopClient";
import { useChat } from "@/scopes/ChatScope";
import { useLayout } from "@/scopes/LayoutScope";

import { useWorkLogGrowth } from "./workLogGrowth";
import type { LogEntry } from "./workLogState";
import { ToolStep } from "./WorkLogToolStep";

import classes from "./WorkLog.module.css";

const INTERVAL_MS = 90;
const CHARS_PER_STEP = 14;
const PREVIEW_CHARS = 900;
/** Longer than the preview's height transition, in case that transition never runs. */
const GROW_FALLBACK_MS = 500;

interface ReasoningStepProps {
  entry: Cell<LogEntry>;
}

/** Paced live streaming, lazy historical fetch, and smooth height growth for a reasoning preview. */
function useReasoningPreview(entry: Cell<LogEntry>) {
  const { selected, liveReasoning, live } = useChat();
  const { prefersReducedMotion } = useLayout();
  const visibility = useDocumentVisibility();
  const growingRows = useWorkLogGrowth();
  const row = {};
  const initial = entry.peek();
  let streaming = initial.kind === "reasoning" && "live" in initial;
  const text = Cell.source(streaming ? liveReasoning.peek().slice(-PREVIEW_CHARS) : "");
  const previewRef = Cell.source<HTMLElement | null>(null);
  const textRef = Cell.source<HTMLElement | null>(null);
  const scrolled = Cell.source(false);
  const growing = Cell.source(false);
  const blockSize = Cell.source<string | undefined>(undefined);
  // A streamed preview grows a line at a time; historical previews load at their full height.
  const easeHeight = streaming && !prefersReducedMotion.peek();

  const controller = new AbortController();
  let latest = liveReasoning.peek();
  let cursor = streaming ? latest.length : 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let growTimer: ReturnType<typeof setTimeout> | undefined;
  let inView = false;
  let requested = false;
  let height = -1;

  const setGrowing = (next: boolean) => {
    if (next) growingRows.add(row);
    else growingRows.delete(row);
    growing.set(next);
  };
  const stop = () => {
    clearTimeout(timer);
    timer = undefined;
  };
  const grown = () => {
    clearTimeout(growTimer);
    growTimer = undefined;
    setGrowing(false);
  };
  const paint = () => {
    timer = undefined;
    if (!streaming) return;
    const source = liveReasoning.peek();
    const immediate =
      visibility.peek() !== "visible" ||
      prefersReducedMotion.peek() ||
      live.peek()?.kind !== "thinking";
    if (immediate) cursor = source.length;
    else if (source.length - cursor > 180) cursor = source.length - 100;
    else cursor = Math.min(source.length, cursor + CHARS_PER_STEP);
    text.set(source.slice(Math.max(0, cursor - PREVIEW_CHARS), cursor));
    if (cursor < source.length) timer = setTimeout(paint, INTERVAL_MS);
  };
  const onDelta = (value: string) => {
    if (!streaming) return;
    if (!value) {
      stop();
      text.set(latest.slice(-PREVIEW_CHARS));
      cursor = latest.length;
      return;
    }
    latest = value;
    if (cursor === 0) {
      cursor = Math.min(value.length, CHARS_PER_STEP);
      text.set(value.slice(0, cursor));
    }
    if (timer === undefined && cursor < value.length) timer = setTimeout(paint, INTERVAL_MS);
  };
  const load = () => {
    if (!inView || streaming || requested || text.peek()) return;
    const current = entry.peek();
    if (current.kind !== "reasoning" || !("messageId" in current)) return;
    const ref = selected.peek();
    if (ref === null) return;
    requested = true;
    void getConversationMessageParts(ref.device, ref.id, current.messageId, controller.signal)
      .then((parts) => {
        if (!controller.signal.aborted) {
          text.set(
            parts
              .filter((part) => part.type === "reasoning" && typeof part.text === "string")
              .map((part) => part.text)
              .join("\n")
              .slice(-PREVIEW_CHARS),
          );
        }
      })
      .catch((error: unknown) => {
        if (!controller.signal.aborted) console.error("Could not load reasoning:", error);
      });
  };

  entry.listen((current) => {
    if (current.kind !== "reasoning" || !("messageId" in current)) return;
    if (streaming) {
      streaming = false;
      stop();
      text.set(latest.slice(-PREVIEW_CHARS));
    } else {
      load();
    }
  });
  liveReasoning.listen(onDelta);
  live.listen(() => {
    if (streaming && live.peek()?.kind !== "thinking") {
      stop();
      text.set(latest.slice(-PREVIEW_CHARS));
      cursor = latest.length;
    }
  });

  useIntersectionObserver(previewRef, ([observation]) => {
    inView = observation.isIntersecting;
    if (inView) load();
  });

  useResizeObserver(textRef, () => {
    const viewport = previewRef.get();
    const rendered = textRef.get();
    if (viewport === null || rendered === null) return;
    const limit = parseFloat(getComputedStyle(viewport).maxBlockSize);
    const natural = rendered.offsetHeight;
    const next = Number.isFinite(limit) ? Math.min(natural, limit) : natural;
    scrolled.set(natural > next + 1);
    if (!easeHeight || next === height) return;
    // The first measurement sets the starting height; later ones ease to the new height.
    if (height >= 0) {
      setGrowing(true);
      // A transition that never runs (a hidden window, say) must not hold the flag.
      clearTimeout(growTimer);
      growTimer = setTimeout(grown, GROW_FALLBACK_MS);
    }
    height = next;
    blockSize.set(`${next}px`);
  });

  onSetup(() => {
    return () => {
      grown();
      stop();
      controller.abort();
    };
  });

  const onTransitionFinish = (event: TransitionEvent) => {
    if (easeHeight && event.target === previewRef.peek() && event.propertyName === "block-size") {
      grown();
    }
  };

  return {
    text,
    previewRef,
    textRef,
    easeHeight,
    growing,
    scrolled,
    blockSize,
    onTransitionFinish,
  };
}

/** Tool-row preview: pace live text; load historical text only when it enters view. */
export function ReasoningStep(props: ReasoningStepProps) {
  const { entry } = props;
  const { live } = useChat();
  const preview = useReasoningPreview(entry);
  const status = Cell.derived(() =>
    entry.get().kind === "reasoning" && "live" in entry.get() && live.get()?.kind === "thinking"
      ? "running"
      : "complete",
  );
  // A streamed chunk usually stops on a paragraph break, and `pre-wrap` would draw those newlines
  // as empty rows under the preview. Show the text without its outer whitespace so the box hugs
  // what is actually written.
  const shown = Cell.derived(() => preview.text.get().trim());
  const hasText = Cell.derived(() => String(shown.get().length > 0));
  const isScrolled = Cell.derived(() => String(preview.scrolled.get()));
  const isGrowing = Cell.derived(() => (preview.growing.get() ? "true" : undefined));
  const easeHeightAttr = preview.easeHeight ? "true" : undefined;
  // A historical row knows its message has reasoning but not yet how much of it. Reserving the
  // preview box keeps the steps below from moving when the text lands.
  const reserved = "live" in entry.peek() ? undefined : "true";

  return (
    <ToolStep kind="reasoning" label="Reasoning" icon="brain" status={status}>
      <div
        ref={preview.previewRef}
        data-has-text={hasText}
        data-fixed={reserved}
        data-ease-height={easeHeightAttr}
        data-growing={isGrowing}
        data-scrolled={isScrolled}
        class={classes.reasoningPreview}
        onTransitionEnd={preview.onTransitionFinish}
        onTransitionCancel={preview.onTransitionFinish}
        style={{ blockSize: preview.blockSize }}
      >
        <span ref={preview.textRef} class={classes.reasoningText}>
          {shown}
        </span>
      </div>
    </ToolStep>
  );
}
