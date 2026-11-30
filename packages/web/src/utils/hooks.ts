import { Cell, onConnected, onSetup, type SourceCell } from "retend";
import { useDocumentVisibility, useWindowEventListener } from "retend-utils/hooks";

import { copyToClipboard } from "@/platform/host";

/** Copy text and expose a confirmation flag that resets after `durationMs`. */
export function useCopyFeedback(durationMs = 1500) {
  const copied = Cell.source(false);
  let timer: ReturnType<typeof setTimeout> | undefined;

  const copy = async (text: string) => {
    clearTimeout(timer);
    const ok = await copyToClipboard(text);
    copied.set(ok);
    if (ok) timer = setTimeout(() => copied.set(false), durationMs);
  };

  onSetup(() => () => clearTimeout(timer));

  return { copied: copied as Cell<boolean>, copy };
}

/** Run `callback` when the person comes back to the app: it becomes visible, or regains focus. */
export function useWindowReturn(callback: () => void): void {
  const visibility = useDocumentVisibility();
  visibility.listen((state) => {
    if (state === "visible") callback();
  });
  useWindowEventListener("focus", () => {
    if (visibility.peek() === "visible") callback();
  });
}

/**
 * Reactive clock that ticks at `intervalMs` only while the document is visible,
 * and updates immediately when returning to the tab.
 */
export function useVisibleClock(intervalMs: number): Cell<Date> {
  const visibility = useDocumentVisibility();
  const clock = Cell.source(new Date());
  let timer: ReturnType<typeof setInterval> | null = null;

  const stop = () => {
    if (timer !== null) {
      clearInterval(timer);
      timer = null;
    }
  };

  const start = () => {
    if (timer !== null) return;
    timer = setInterval(() => {
      clock.set(new Date());
    }, intervalMs);
  };

  visibility.listen((state) => {
    if (state === "visible") {
      clock.set(new Date());
      start();
    } else {
      stop();
    }
  });

  onSetup(() => {
    if (visibility.peek() === "visible") start();
    return stop;
  });

  return clock;
}

export interface AutoFocusOptions {
  /** Defer focusing until after the current event/paint cycle. */
  defer?: "frame" | "timeout";
}

export interface TextAutoFocusOptions extends AutoFocusOptions {
  /** Adjust text selection after focusing. */
  selection?: "all" | "end";
}

/** Focus an element when it connects, with optional selection or deferred scheduling. */
export function useAutoFocus(
  ref: Cell<HTMLInputElement | HTMLTextAreaElement | null>,
  options?: TextAutoFocusOptions,
): void;
export function useAutoFocus<T extends HTMLElement>(
  ref: Cell<T | null>,
  options?: AutoFocusOptions,
): void;
export function useAutoFocus(
  ref: Cell<HTMLElement | null>,
  options: TextAutoFocusOptions = {},
): void {
  const { defer, selection } = options;

  const apply = (element: HTMLElement) => {
    element.focus();
    if (selection === "all") {
      (element as HTMLInputElement | HTMLTextAreaElement).select();
    } else if (selection === "end") {
      const field = element as HTMLInputElement | HTMLTextAreaElement;
      const end = field.value.length;
      field.setSelectionRange(end, end);
    }
  };

  onConnected(ref, (element) => {
    if (defer === "frame") {
      const frame = requestAnimationFrame(() => apply(element));
      return () => cancelAnimationFrame(frame);
    }
    if (defer === "timeout") {
      const timer = setTimeout(() => apply(element), 0);
      return () => clearTimeout(timer);
    }
    apply(element);
  });
}

interface ResizeLimits {
  min: number;
  max: number;
}

interface EdgeResizeOptions {
  /** The element whose width follows the pointer. */
  target: Cell<HTMLElement | null>;
  /** The side of `target` the handle sits on; the opposite side stays put. */
  edge: "left" | "right";
  /** Width bounds in pixels, read when a drag starts. */
  limits: () => ResizeLimits;
  /** Receives the dragged width in whole pixels. */
  onResize: (width: number) => void;
  /** True while a drag is in progress. */
  resizing: SourceCell<boolean>;
}

/** Pointer handlers for a drag handle that resizes a panel from one of its edges. */
export function useEdgeResize(options: EdgeResizeOptions) {
  const { target, edge, limits, onResize, resizing } = options;
  let anchor = 0;
  let bounds: ResizeLimits = { min: 0, max: 0 };

  const onPointerDown = (event: PointerEvent) => {
    const element = target.get();
    if (element === null) return;
    const rect = element.getBoundingClientRect();
    anchor = edge === "right" ? rect.left : rect.right;
    bounds = limits();
    (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
    resizing.set(true);
  };

  const onPointerMove = (event: PointerEvent) => {
    if (!resizing.peek()) return;
    const width = edge === "right" ? event.clientX - anchor : anchor - event.clientX;
    onResize(Math.round(Math.min(Math.max(width, bounds.min), bounds.max)));
  };

  const stopResize = (event: PointerEvent) => {
    const handle = event.currentTarget as HTMLElement;
    if (handle.hasPointerCapture(event.pointerId)) handle.releasePointerCapture(event.pointerId);
    resizing.set(false);
  };

  const onLostPointerCapture = () => resizing.set(false);

  return { onPointerDown, onPointerMove, stopResize, onLostPointerCapture };
}
