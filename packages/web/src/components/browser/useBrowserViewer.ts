import { Cell, onConnected, onSetup } from "retend";
import { useDocumentVisibility, useResizeObserver } from "retend-utils/hooks";

import {
  closeBrowserTab,
  ownsTab,
  tabOwner,
  type BrowserControl,
  type BrowserInputEvent,
  type BrowserScopeKind,
  type InputOwner,
  type PointerButton,
  type SharedBrowserTab,
} from "@/platform/browserViewer";
import type { DeviceId } from "@/platform/deviceScope";
import { copyToClipboard, getDevicePixelRatio, isMacOS, measureElement } from "@/platform/host";
import { useLayout } from "@/scopes/LayoutScope";

import {
  BrowserSession,
  type DisplayInfo,
  type PresentedGeometry,
  type TransportState,
} from "./browserSession";

import classes from "./Browser.module.css";

export interface BrowserViewerProps {
  /** The conversation or thread the browser was opened from: its tabs come first, and a tab it
   * shares with others is reached through it. */
  kind: BrowserScopeKind;
  id: string;
  /** The computer whose tab is being watched. */
  device: Cell<DeviceId>;
  /** Every tab of that computer's one browser. */
  tabs: Cell<SharedBrowserTab[]>;
  error: Cell<string | null>;
  onTabsChange: (tabs: SharedBrowserTab[]) => void;
  onRefresh: () => Promise<void>;
  onClose: () => void;
  onViewportChange?: (size: Size) => void;
}

// The hidden text field always holds this one invisible character. Soft keyboards
// (Gboard reports Backspace as keyCode 229) then still produce a deletion to forward.
const SENTINEL = "​";
// Keys forwarded as key presses with full modifier state. Printable characters
// without primary/ctrl/alt modifiers arrive via input/text so IMEs, dead keys,
// and AltGr compose before anything is sent.
const FORWARDED_KEYS = new Set([
  "Enter",
  "Tab",
  "Backspace",
  "Delete",
  "Escape",
  "ArrowLeft",
  "ArrowRight",
  "ArrowUp",
  "ArrowDown",
  "Home",
  "End",
  "PageUp",
  "PageDown",
  "Insert",
  ...Array.from({ length: 11 }, (_, i) => `F${i + 1}`),
]);
// Host-browser shortcuts we must not steal from Squire's window.
const HOST_RESERVED_PRIMARY = new Set(["q", "w", "t", "n", "tab", "+", "-", "=", "0"]);
interface UnknownSize {
  width: unknown;
  height: unknown;
}
const BUTTON_NAMES: PointerButton[] = ["left", "middle", "right", "back", "forward"];
const CLEAR_CONTROL_TYPES = new Set(["back", "forward", "reload", "resize"]);
const PRIMARY_SHORTCUTS: Record<string, Record<string, unknown>> = {
  c: { type: "clipboard", op: "copy" },
  x: { type: "clipboard", op: "cut" },
  r: { type: "reload" },
};
const BARE_MODIFIERS = new Set(["Shift", "Control", "Alt", "Meta"]);

type Size = { width: number; height: number };
type Point = { x: number; y: number };
interface QueuedMove extends Point {
  buttons: number;
  modifiers: number;
}
interface WheelDelta extends Point {
  dx: number;
  dy: number;
}

const sameSize = (a: Size | null, b: Size) =>
  a !== null && a.width === b.width && a.height === b.height;
const isSize = (value: unknown): value is Size => {
  if (typeof value !== "object" || value === null || !("width" in value) || !("height" in value))
    return false;
  const { width, height } = value as UnknownSize;
  return (
    typeof width === "number" &&
    typeof height === "number" &&
    Number.isInteger(width) &&
    Number.isInteger(height) &&
    width > 0 &&
    height > 0 &&
    width <= 3840 &&
    height <= 3840
  );
};
const modifiers = (event: MouseEvent | KeyboardEvent) =>
  (event.altKey ? 1 : 0) |
  (event.ctrlKey ? 2 : 0) |
  (event.metaKey ? 4 : 0) |
  (event.shiftKey ? 8 : 0);

function chunkUtf16(text: string, maxLen = 4096): string[] {
  const chunks: string[] = [];
  for (let pos = 0; pos < text.length; ) {
    let end = Math.min(text.length, pos + maxLen);
    if (end < text.length && end > pos) {
      const code = text.charCodeAt(end - 1);
      if (code >= 0xd800 && code <= 0xdbff) end -= 1;
    }
    chunks.push(text.slice(pos, end));
    pos = end;
  }
  return chunks;
}

/** Leading-edge 120Hz (8ms) coalescer for continuous pointer/wheel streams. */
function createCoalescer<T>(emit: (value: T) => void, merge: (prev: T, next: T) => T) {
  let pending: T | null = null;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const flush = () => {
    timer = undefined;
    const item = pending;
    pending = null;
    if (item !== null) {
      emit(item);
      timer = setTimeout(flush, 8);
    }
  };
  return {
    push(value: T) {
      if (timer === undefined) {
        emit(value);
        timer = setTimeout(flush, 8);
      } else {
        pending = pending === null ? value : merge(pending, value);
      }
    },
    flushNow() {
      if (timer === undefined) return;
      clearTimeout(timer);
      timer = undefined;
      const item = pending;
      pending = null;
      if (item !== null) emit(item);
    },
    clear() {
      clearTimeout(timer);
      timer = undefined;
      pending = null;
    },
  };
}

const PRESETS: Record<string, Size> = {
  desktop: { width: 1280, height: 720 },
  laptop: { width: 1120, height: 630 },
  tablet: { width: 820, height: 1180 },
  phone: { width: 390, height: 844 },
};

export function useBrowserViewer(props: BrowserViewerProps) {
  const { isCoarsePointer } = useLayout();
  const visible = useDocumentVisibility();
  const stage = Cell.source<HTMLDivElement | null>(null);
  // One image surface; the worker session owns the canvas inside it.
  const surface = Cell.source<HTMLDivElement | null>(null);
  const keyboard = Cell.source<HTMLTextAreaElement | null>(null);
  const home = { kind: props.kind, id: props.id };
  /** The first tab of the conversation or thread this was opened from, else any tab. */
  const homeTab = (list: SharedBrowserTab[]) =>
    (list.find((item) => ownsTab(item, home.kind, home.id)) ?? list[0])?.tab ?? "";
  const selected = Cell.source(homeTab(props.tabs.get()));
  const state = Cell.source<TransportState>("connecting");
  // Avoid flashing a full-screen loading scrim during fast local tab changes.
  const connectionStatusVisible = Cell.source(false);
  const status = Cell.source<string | null>(null);
  /** Whether the Tabs popover is open. */
  const tabList = Cell.source(false);
  const zoom = Cell.source(false);
  const actualSize = Cell.source(false);
  const exactDetail = Cell.source(false);
  const hasFrame = Cell.source(false);
  const paused = Cell.source(false);
  const inputOwner = Cell.source<InputOwner>("none");
  const reducedDetail = Cell.source(false);
  const activeControl = Cell.source<BrowserControl | null>(null);
  const pixelWidth = Cell.source(0);
  const viewport = Cell.source<Size>(
    props.tabs.get().find((item) => item.tab === selected.get())?.viewport ?? PRESETS.laptop,
  );
  // Tab metadata is available before any stream starts. Retain the latest
  // reported dimensions independently for each tab, including after resizing.
  const knownViewports = new Map(
    props.tabs
      .get()
      .filter((item) => item.viewport)
      .map((item) => [item.tab, item.viewport!] as const),
  );
  const availableWidth = Cell.source(0);
  const availableHeight = Cell.source(0);

  let presented: PresentedGeometry | null = null;
  let connectionStatusTimer: ReturnType<typeof setTimeout> | undefined;
  let viewportTimer: ReturnType<typeof setTimeout> | undefined;
  let disposed = false;
  let touchY = 0;
  let touchX = 0;
  /** The surface's top-left in window coordinates, measured ahead of input (see `refreshOrigin`). */
  let surfaceOrigin: Point | null = null;
  let originRequest = 0;
  let lastPointerType = "mouse";
  let dragging: PointerButton | null = null;
  let composing = false;

  const tab = Cell.derived(
    () => props.tabs.get().find((item) => item.tab === selected.get()) ?? null,
  );
  const currentSize = Cell.derived(() => {
    const size = viewport.get();
    return String(size.width) + " × " + String(size.height);
  });
  const viewportChanged = Cell.derived(() => {
    const base = tab.get()?.defaultViewport;
    const size = viewport.get();
    return (
      base !== null &&
      base !== undefined &&
      (base.width !== size.width || base.height !== size.height)
    );
  });
  const viewScale = Cell.derived(() => {
    const size = viewport.get();
    if (actualSize.get()) {
      // One source pixel per device pixel, when the source declared its size.
      const pixels = pixelWidth.get();
      return pixels > 0 ? pixels / getDevicePixelRatio() / size.width : 1;
    }
    const width = availableWidth.get();
    const height = availableHeight.get();
    if (width <= 0 || height <= 0) return 0;
    const fit = Math.min(1, width / size.width, height / size.height);
    return fit * (zoom.get() ? 1.8 : 1);
  });
  const surfacePxWidth = Cell.derived(() => viewport.get().width * viewScale.get());
  const surfacePxHeight = Cell.derived(() => viewport.get().height * viewScale.get());
  const surfaceWidth = Cell.derived(() => `${surfacePxWidth.get()}px`);
  const surfaceHeight = Cell.derived(() => `${surfacePxHeight.get()}px`);
  const canInput = Cell.derived(() => state.get() === "live" && hasFrame.get() && !paused.get());
  const cannotInput = Cell.derived(() => !canInput.get());
  const otherController = Cell.derived(() => inputOwner.get() === "other");
  const viewportFor = (id: string) =>
    knownViewports.get(id) ??
    props.tabs.get().find((item) => item.tab === id)?.viewport ??
    PRESETS.laptop;
  const updateViewport = (size: Size, id = selected.get()) => {
    if (size.width < 1 || size.height < 1) return;
    knownViewports.set(id, size);
    if (selected.get() !== id || sameSize(viewport.get(), size)) return;
    viewport.set(size);
    props.onViewportChange?.(size);
  };

  const display = (): DisplayInfo => {
    const scale = zoom.get() ? 1.8 : 1;
    return {
      displayWidth: Math.round(availableWidth.get() * scale),
      displayHeight: Math.round(availableHeight.get() * scale),
      dpr: Math.min(8, Math.max(0.25, getDevicePixelRatio())),
    };
  };

  const session = new BrowserSession(classes.frame, {
    presented: (geometry) => {
      if (disposed) return;
      presented = geometry;
      pixelWidth.set(geometry.pixelWidth);
      updateViewport({ width: geometry.cssWidth, height: geometry.cssHeight });
      hasFrame.set(true);
      clearTimeout(connectionStatusTimer);
      connectionStatusTimer = undefined;
      connectionStatusVisible.set(false);
    },
    state: (next) => {
      if (disposed) return;
      state.set(next);
      if (next === "offline") connectionStatusVisible.set(true);
    },
    input: (outcome) => {
      if (disposed) return;
      if (!outcome.ok) {
        status.set(
          outcome.code === "input_owned"
            ? "Another viewer is controlling this tab."
            : (outcome.message ?? "Browser input was rejected."),
        );
        return;
      }
      status.set(null);
      if (typeof outcome.clipboardText === "string" && outcome.clipboardText.length > 0) {
        void copyToClipboard(outcome.clipboardText).then((ok) => {
          if (!ok && !disposed) {
            status.set("Copied on the remote page; browser blocked local clipboard access.");
          }
        });
      }
      if (isSize(outcome.viewport)) {
        knownViewports.set(selected.get(), outcome.viewport);
        void props.onRefresh();
      }
    },
    focus: () => {
      // Native mobile keyboard entry, without changing the remote viewport.
      if (!disposed && isCoarsePointer.peek()) keyboard.get()?.focus();
    },
    control: (control) => {
      if (!disposed) activeControl.set(control);
    },
    owner: (owner) => {
      if (!disposed) {
        inputOwner.set(owner);
        if (owner === "other") activeControl.set(null);
      }
    },
    detail: (reduced) => {
      if (!disposed) reducedDetail.set(reduced);
    },
    paused: (value) => {
      if (!disposed) paused.set(value);
    },
    terminal: () => {
      // The membership update can race this close, so refresh immediately.
      if (!disposed) void props.onRefresh();
    },
  });

  surface.listen((element) => {
    if (element) session.attach(element);
  });

  const scheduleViewportSync = () => {
    clearTimeout(viewportTimer);
    viewportTimer = setTimeout(() => {
      viewportTimer = undefined;
      if (!disposed) session.viewport(display());
    }, 150);
  };

  const closeTransport = () => {
    clearTimeout(connectionStatusTimer);
    connectionStatusTimer = undefined;
    activeControl.set(null);
    session.disconnect();
  };

  const connect = (tabId: string) => {
    closeTransport();
    if (visible.get() !== "visible") {
      state.set("reconnecting");
      return;
    }
    if (tabId === "") {
      props.onClose();
      return;
    }
    Cell.batch(() => {
      state.set("connecting");
      connectionStatusVisible.set(false);
    });
    connectionStatusTimer = setTimeout(() => {
      if (!disposed && state.get() !== "live") connectionStatusVisible.set(true);
    }, 300);
    const entry = props.tabs.get().find((item) => item.tab === tabId);
    const owner = entry ? tabOwner(entry, home) : home;
    session.connect(props.device.get(), owner.kind, owner.id, tabId, display(), exactDetail.get());
  };

  const send = (input: Record<string, unknown>) => {
    if (!canInput.get()) return;
    if (CLEAR_CONTROL_TYPES.has(String(input.type))) activeControl.set(null);
    session.send(input as unknown as BrowserInputEvent);
  };
  // Line breaks become Enter presses; the server accepts at most 4096 characters per text event.
  const sendText = (text: string, type: "text" | "composition" = "text") => {
    text.split(/\r\n|\r|\n/).forEach((line, index) => {
      if (index > 0) send({ type: "key", key: "Enter" });
      for (const chunk of chunkUtf16(line)) send({ type, text: chunk });
    });
  };
  const resetField = (field: HTMLTextAreaElement) => {
    field.value = SENTINEL;
    field.setSelectionRange(SENTINEL.length, SENTINEL.length);
  };
  const fieldText = (field: HTMLTextAreaElement) => field.value.split(SENTINEL).join("");
  keyboard.listen((field) => {
    if (field) resetField(field);
  });

  const changeTab = (id: string) => {
    if (selected.get() === id) {
      tabList.set(false);
      return;
    }
    Cell.batch(() => {
      selected.set(id);
      zoom.set(false);
      actualSize.set(false);
      tabList.set(false);
      status.set(null);
      activeControl.set(null);
    });
    presented = null;
    session.reset();
    Cell.batch(() => {
      hasFrame.set(false);
      paused.set(false);
      inputOwner.set("none");
    });
    updateViewport(viewportFor(id), id);
    connect(id);
  };

  /** Map surface-local pixels into remote CSS coordinates; points outside the
   * actual image rectangle are rejected unless clamped for a drag or scroll. */
  const pointFromLocal = (localX: number, localY: number, clamp = false): Point | null => {
    const geometry = presented;
    const width = surfacePxWidth.peek();
    const height = surfacePxHeight.peek();
    if (!geometry || width < 1 || height < 1) return null;
    let x = (localX * geometry.cssWidth) / width;
    let y = (localY * geometry.cssHeight) / height;
    if (clamp) {
      x = Math.max(0, Math.min(geometry.cssWidth - 0.01, x));
      y = Math.max(0, Math.min(geometry.cssHeight - 0.01, y));
    }
    if (x < 0 || y < 0 || x >= geometry.cssWidth || y >= geometry.cssHeight) return null;
    return { x, y };
  };
  /** Map window coordinates through the measured surface origin. */
  const pointFromClient = (clientX: number, clientY: number, clamp = false): Point | null => {
    const origin = surfaceOrigin;
    if (origin === null) return null;
    return pointFromLocal(clientX - origin.x, clientY - origin.y, clamp);
  };
  /**
   * Re-measure the surface's origin whenever layout may have moved it (mount, stage resize or
   * scroll, view scale, the pointer arriving), so input handlers never read layout. Measurement
   * is asynchronous; a newer request supersedes an older one.
   */
  const refreshOrigin = () => {
    const element = surface.peek();
    if (element === null) return;
    const request = ++originRequest;
    void measureElement(element).then((rect) => {
      if (request === originRequest && !disposed) surfaceOrigin = { x: rect.x, y: rect.y };
    });
  };
  const pointerDown = (event: PointerEvent) => {
    lastPointerType = event.pointerType;
    if (event.pointerType === "touch" || zoom.get() || !canInput.get()) return;
    const button = BUTTON_NAMES[event.button];
    const point = pointFromClient(event.clientX, event.clientY);
    if (!button || !point) return;
    event.preventDefault();
    (event.currentTarget as HTMLElement).setPointerCapture?.(event.pointerId);
    dragging = button;
    send({
      type: "pointerDown",
      ...point,
      button,
      buttons: event.buttons,
      modifiers: modifiers(event),
      clickCount: Math.max(1, Math.min(3, event.detail || 1)),
    });
    // Desktop typing goes through the hidden field, where IMEs and dead keys compose.
    if (!isCoarsePointer.peek()) keyboard.get()?.focus({ preventScroll: true });
  };
  const clampDelta = (n: number) => Math.max(-3000, Math.min(3000, n));
  const moveCoalescer = createCoalescer<QueuedMove>(
    (sample) => send({ type: "pointerMove", ...sample }),
    (_prev, next) => next,
  );
  const wheelCoalescer = createCoalescer<WheelDelta>(
    (delta) => send({ type: "wheel", ...delta }),
    (prev, next) => ({
      x: next.x,
      y: next.y,
      dx: clampDelta(prev.dx + next.dx),
      dy: clampDelta(prev.dy + next.dy),
    }),
  );
  const pointerMove = (event: PointerEvent) => {
    if (event.pointerType === "touch" || !canInput.get()) return;
    const point = pointFromClient(event.clientX, event.clientY, dragging !== null);
    if (!point) return;
    moveCoalescer.push({ ...point, buttons: event.buttons, modifiers: modifiers(event) });
  };
  const pointerUp = (event: PointerEvent) => {
    if (!dragging) return;
    const button = dragging;
    dragging = null;
    moveCoalescer.flushNow();
    const point = pointFromClient(event.clientX, event.clientY, true);
    if (!point) return;
    send({
      type: "pointerUp",
      ...point,
      button,
      buttons: event.buttons,
      modifiers: modifiers(event),
      clickCount: Math.max(1, Math.min(3, event.detail || 1)),
    });
  };
  const contextMenu = (event: MouseEvent) => {
    if (canInput.get()) event.preventDefault();
  };
  // Touch taps use balanced click compatibility.
  const click = (event: MouseEvent) => {
    if (lastPointerType !== "touch") return;
    const point = pointFromClient(event.clientX, event.clientY);
    if (!point) return;
    send({ type: "click", ...point });
    if (!isCoarsePointer.peek()) keyboard.get()?.focus({ preventScroll: true });
  };
  const queueWheel = (point: Point, dx: number, dy: number) =>
    wheelCoalescer.push({ ...point, dx: clampDelta(dx), dy: clampDelta(dy) });
  const wheel = (event: WheelEvent) => {
    if (zoom.get() || actualSize.get() || !canInput.get()) return;
    if (activeControl.get() !== null) activeControl.set(null);
    const point = pointFromClient(event.clientX, event.clientY, true);
    if (!point) return;
    event.preventDefault();
    queueWheel(point, event.deltaX, event.deltaY);
  };
  const touchStart = (event: TouchEvent) => {
    if (activeControl.get() !== null) return;
    const touch = event.touches[0];
    if (touch) {
      touchX = touch.clientX;
      touchY = touch.clientY;
    }
  };
  const touchMove = (event: TouchEvent) => {
    if (activeControl.get() !== null) return;
    const count = event.touches.length;
    if ((zoom.get() && count !== 2) || (!zoom.get() && count !== 1)) return;
    const point = event.touches[0];
    if (!point) return;
    const x = point.clientX,
      y = point.clientY;
    const dx = (touchX - x) * 1.7,
      dy = (touchY - y) * 1.7;
    touchX = x;
    touchY = y;
    const coords = pointFromClient(x, y, true);
    if (!coords || !canInput.get()) return;
    event.preventDefault();
    queueWheel(coords, dx, dy);
  };
  const restoreFocus = () => {
    if (!isCoarsePointer.peek()) keyboard.get()?.focus({ preventScroll: true });
    else stage.get()?.focus({ preventScroll: true });
  };
  const dismissControl = () => {
    activeControl.set(null);
    restoreFocus();
  };
  const selectControlOption = (selectedIndex: number) => {
    const ctl = activeControl.get();
    if (!ctl || ctl.kind !== "select") return;
    activeControl.set(null);
    send({
      type: "control",
      controlId: ctl.controlId,
      kind: "select",
      selectedIndex,
    });
    restoreFocus();
  };
  const updateControlValue = (value: string) => {
    const ctl = activeControl.get();
    if (!ctl || ctl.kind === "select") return;
    send({
      type: "control",
      controlId: ctl.controlId,
      kind: ctl.kind,
      value,
    });
  };
  const isPrimaryShortcut = (event: KeyboardEvent) => {
    if (event.getModifierState("AltGraph")) return false;
    return isMacOS() ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey;
  };
  const forwardKeyEvent = (event: KeyboardEvent, fromField: boolean) => {
    if (
      !canInput.get() ||
      event.isComposing ||
      (fromField && event.keyCode === 229) ||
      activeControl.get() !== null ||
      BARE_MODIFIERS.has(event.key)
    )
      return;
    const mods = modifiers(event);
    const primary = isPrimaryShortcut(event);
    const lower = event.key.toLowerCase();
    const isSingleChar = [...event.key].length === 1;
    const dispatchKey = (stopProp: boolean, withPrimary = false) => {
      event.preventDefault();
      if (stopProp) event.stopPropagation();
      send({
        type: "key",
        key: event.key,
        code: event.code || undefined,
        modifiers: mods,
        ...(withPrimary ? { primary: true } : {}),
        mac: isMacOS(),
      });
    };

    if (primary) {
      // Leave host-window / DevTools shortcuts untouched.
      if (HOST_RESERVED_PRIMARY.has(lower)) return;
      if ((lower === "i" || lower === "j" || lower === "c") && (event.altKey || event.shiftKey))
        return;
      if (lower === "r" && event.shiftKey) return;
      // Let Cmd/Ctrl+V trigger the native paste event (handled by `paste`).
      if (lower === "v" && !event.shiftKey && !event.altKey) return;
      const shortcut = !event.shiftKey && !event.altKey ? PRIMARY_SHORTCUTS[lower] : undefined;
      if (shortcut) {
        event.preventDefault();
        event.stopPropagation();
        send(shortcut);
        return;
      }
      if (FORWARDED_KEYS.has(event.key) || isSingleChar) dispatchKey(true, true);
      return;
    }

    // Non-primary shortcuts (e.g., Ctrl+... on Mac, Alt+Arrow, Shift+Arrow, Escape, Tab, etc.).
    const hasNonShiftMod = (mods & (1 | 2 | 4)) !== 0 && !event.getModifierState("AltGraph");
    if (FORWARDED_KEYS.has(event.key)) {
      dispatchKey(event.key === "Escape");
      return;
    }
    if (hasNonShiftMod && isSingleChar) {
      // On macOS, Option+printable keys produce accented characters via the hidden textarea
      // (handled by `fieldInput`). Only intercept Ctrl/Meta combos here.
      const isMacAltChar = isMacOS() && event.altKey && !event.ctrlKey && !event.metaKey;
      if (!isMacAltChar) {
        dispatchKey(true);
        return;
      }
    }
    // Plain character typed while the stage itself has focus (desktop fallback).
    if (!fromField && isSingleChar) {
      event.preventDefault();
      send({ type: "text", text: event.key });
    }
  };
  const keyDown = (event: KeyboardEvent) => forwardKeyEvent(event, false);
  const fieldKeyDown = (event: KeyboardEvent) => forwardKeyEvent(event, true);
  let pasteTimer: ReturnType<typeof setTimeout> | undefined;
  const paste = (event: ClipboardEvent) => {
    if (!canInput.get() || activeControl.get() !== null) return;
    const text = event.clipboardData?.getData("text/plain");
    if (!text) return;
    event.preventDefault();
    event.stopPropagation();
    const chunks = chunkUtf16(text.replace(/\r\n?/g, "\n").slice(0, 256 * 1024));
    // Pace large multi-chunk pastes so they never overflow MAX_DISCRETE_QUEUE (64).
    for (const chunk of chunks.splice(0, 16)) send({ type: "text", text: chunk });
    if (chunks.length > 0) {
      clearTimeout(pasteTimer);
      const pump = () => {
        if (disposed || !canInput.get()) return;
        for (const chunk of chunks.splice(0, 8)) send({ type: "text", text: chunk });
        if (chunks.length > 0) pasteTimer = setTimeout(pump, 50);
      };
      pasteTimer = setTimeout(pump, 50);
    }
    const field = keyboard.get();
    if (field) resetField(field);
  };
  const fieldInput = (event: Event) => {
    const field = event.currentTarget as HTMLTextAreaElement;
    const input = event as InputEvent;
    // Gboard composes nearly every word. Clearing the field mid-composition
    // desynchronizes it and repeats letters, so wait for compositionend.
    if (composing || input.isComposing) return;
    if (input.inputType === "deleteContentBackward") send({ type: "key", key: "Backspace" });
    else if (input.inputType === "deleteContentForward") send({ type: "key", key: "Delete" });
    else if (input.inputType === "insertLineBreak" || input.inputType === "insertParagraph")
      send({ type: "key", key: "Enter" });
    else sendText(fieldText(field));
    resetField(field);
  };
  const fieldCompositionStart = () => {
    composing = true;
  };
  const fieldCompositionEnd = (event: CompositionEvent) => {
    composing = false;
    const field = event.currentTarget as HTMLTextAreaElement;
    // Reading the field (not event.data) keeps this idempotent with Firefox's
    // trailing input event, which then finds only the sentinel.
    sendText(fieldText(field), "composition");
    resetField(field);
  };
  const chooseSize = (value: string) => {
    if (value === "fit" || value === "zoom" || value === "actual") {
      Cell.batch(() => {
        zoom.set(value === "zoom");
        actualSize.set(value === "actual");
      });
      session.viewport(display());
      return;
    }
    if (value === "exact") {
      const next = !exactDetail.get();
      exactDetail.set(next);
      session.exactDetail(next);
      return;
    }
    if (value === "reset") {
      const base = tab.get()?.defaultViewport;
      if (base) send({ type: "resize", ...base });
    } else if (value === "match") {
      const area = stage.get();
      if (!area) return;
      send({
        type: "resize",
        width: Math.max(240, Math.min(3840, area.clientWidth)),
        height: Math.max(240, Math.min(3840, area.clientHeight)),
      });
    } else if (PRESETS[value]) {
      send({ type: "resize", ...PRESETS[value] });
    }
  };
  const claimControl = () => {
    session.claim();
    status.set(null);
  };
  const closing = Cell.task(async (id: string) => {
    const entry = props.tabs.get().find((item) => item.tab === id);
    const owner = entry ? tabOwner(entry, home) : home;
    await closeBrowserTab(props.device.get(), owner.kind, owner.id, id);
    // Update the tab list immediately; a subsequent refresh reconciles popups.
    props.onTabsChange(props.tabs.get().filter((item) => item.tab !== id));
    await props.onRefresh();
  });
  const remove = (id: string) => closing.runWith(id);
  const detachError = Cell.derived(() => closing.error.get()?.message ?? null);

  const refresh = () => connect(selected.get());

  visible.listen((isVisible) => {
    if (isVisible !== "visible") {
      // A hidden document releases its socket and input lease.
      closeTransport();
      state.set("reconnecting");
    } else if (selected.get() !== "") {
      // Background/foreground never activates a native headed browser window;
      // a visible document creates a fresh connection.
      connect(selected.get());
    }
  });
  props.tabs.listen((latest) => {
    if (disposed) return;
    const ids = new Set(latest.map((item) => item.tab));
    for (const id of knownViewports.keys()) if (!ids.has(id)) knownViewports.delete(id);
    for (const item of latest) {
      if (!item.viewport) continue;
      knownViewports.set(item.tab, item.viewport);
      // Before the first image, metadata sizes the surface; afterwards only
      // presented images do, so old pixels keep their old geometry.
      if (item.tab === selected.get() && !hasFrame.get()) updateViewport(item.viewport);
    }
    if (latest.length && !ids.has(selected.get())) {
      changeTab(homeTab(latest));
    } else if (!latest.length) {
      closeTransport();
      selected.set("");
      props.onClose();
    }
  });
  tabList.listen((open) => {
    if (open) activeControl.set(null);
  });
  zoom.listen(() => {
    activeControl.set(null);
    session.viewport(display());
  });
  onSetup(() => {
    // Viewing a stream never activates the separate native browser window.
    connect(selected.get());

    return () => {
      disposed = true;
      clearTimeout(connectionStatusTimer);
      clearTimeout(viewportTimer);
      clearTimeout(pasteTimer);
      wheelCoalescer.clear();
      moveCoalescer.clear();
      session.dispose();
      presented = null;
    };
  });

  useResizeObserver([stage], () => {
    const element = stage.get();
    if (element !== null) {
      Cell.batch(() => {
        availableWidth.set(element.clientWidth);
        availableHeight.set(element.clientHeight);
      });
      scheduleViewportSync();
      refreshOrigin();
    }
  });
  onConnected(surface, refreshOrigin);
  surfacePxWidth.listen(refreshOrigin);
  surfacePxHeight.listen(refreshOrigin);

  return {
    stage,
    surface,
    refreshOrigin,
    keyboard,
    selected,
    state,
    connectionStatusVisible,
    status,
    tabList,
    zoom,
    exactDetail,
    hasFrame,
    paused,
    inputOwner,
    otherController,
    reducedDetail,
    activeControl,
    viewport,
    tab,
    currentSize,
    viewportChanged,
    surfaceWidth,
    surfaceHeight,
    cannotInput,
    connect,
    changeTab,
    click,
    pointerDown,
    pointerMove,
    pointerUp,
    contextMenu,
    wheel,
    touchStart,
    touchMove,
    keyDown,
    fieldKeyDown,
    fieldInput,
    fieldCompositionStart,
    fieldCompositionEnd,
    paste,
    dismissControl,
    selectControlOption,
    updateControlValue,
    chooseSize,
    claimControl,
    remove,
    refresh,
    send,
    detachError,
  };
}
