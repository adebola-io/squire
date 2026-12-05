import { Cell, createScope, type SourceCell, useScopeContext } from "retend";
import { useMatchMedia, useWindowSize } from "retend-utils/hooks";
import type { JSX } from "retend/jsx-runtime";

import { readStorageItem, writeStorageItem } from "@/platform/host";

const SIDEBAR_WIDTH_KEY = "squire:sidebar-width:v1";
/** Default desktop sidebar width in CSS (`--squire-sidebar-width: min(40dvw, 275px)`). */
export const SIDEBAR_DEFAULT_WIDTH_PX = 275;
export const SIDEBAR_DEFAULT_VIEWPORT_SHARE = 0.4;
/** Dragged sidebar width bounds: fixed pixels, and never more than this share of the window. */
export const SIDEBAR_MIN_WIDTH_PX = 200;
export const SIDEBAR_MAX_WIDTH_PX = 440;
export const SIDEBAR_MAX_VIEWPORT_SHARE = 0.45;
/** Narrow-viewport drawer width in CSS (`min(calc(8rem * 2 + 4rem), 85dvw)` = `min(320px, 85dvw)`). */
export const SIDEBAR_DRAWER_MAX_WIDTH_PX = 320;
export const SIDEBAR_DRAWER_VIEWPORT_SHARE = 0.85;
/** Default and dragged right-panel width bounds matching CSS (`min(50dvw, 460px)` / `min(w, 60dvw)`). */
export const RIGHT_PANEL_DEFAULT_WIDTH_PX = 460;
export const RIGHT_PANEL_DEFAULT_VIEWPORT_SHARE = 0.5;
export const RIGHT_PANEL_MIN_WIDTH_PX = 360;
export const RIGHT_PANEL_MAX_WIDTH_PX = 720;
export const RIGHT_PANEL_MAX_VIEWPORT_SHARE = 0.6;
/** Container width threshold (58rem at 16px root) above which a scoped inspector docks on the right. */
export const SIDE_PANEL_THRESHOLD_PX = 58 * 16;

/** CSS for a dragged width, still capped by the window as it is resized later. */
export function sidebarWidthCss(width: number): string {
  return `min(${width}px, ${SIDEBAR_MAX_VIEWPORT_SHARE * 100}dvw)`;
}

/**
 * Store sidebar visibility as a layout preference. Keep route and detail selections in the URL.
 */
interface LayoutState {
  sidebarIsOpen: SourceCell<boolean>;
  /** True when the sidebar is currently presented as a modal drawer over content. */
  sidebarIsModal: Cell<boolean>;
  /** Sidebar width in pixels once dragged; null keeps the shared default. */
  sidebarWidth: SourceCell<number | null>;
  /** Resolved sidebar width in pixels (drawer width on narrow viewports, desktop width otherwise). */
  effectiveSidebarWidth: Cell<number>;
  /** Horizontal pixels the sidebar occupies beside MainContent (0 when closed or modal). */
  dockedSidebarWidth: Cell<number>;
  /** True while the user is dragging the sidebar edge handle. */
  sidebarResizing: SourceCell<boolean>;
  /** Whether the chat search palette is open. */
  searchOpen: SourceCell<boolean>;
  /** Side panel width in pixels once dragged; null keeps the shared default. */
  rightPanelWidth: SourceCell<number | null>;
  /** Resolved side panel width in pixels, matching `--right-panel-open-width`. */
  effectiveRightPanelWidth: Cell<number>;
  /** Horizontal pixels available to MainContent / SplitChatStage. */
  stageWidth: Cell<number>;
  /** Below the sidebar breakpoint: the sidebar is a drawer and the side panel a sheet. */
  isNarrow: Cell<boolean>;
  /** A phone or touch device: menus follow mobile conventions and open as bottom sheets. */
  isMobile: Cell<boolean>;
  /** Primary pointer is coarse (touchscreen). */
  isCoarsePointer: Cell<boolean>;
  /** User requested reduced motion. */
  prefersReducedMotion: Cell<boolean>;
}

interface LayoutProviderProps {
  children: JSX.Children;
}

const LayoutScope = createScope<LayoutState>("Layout");

/**
 * Sidebar breakpoint in rem. Start collapsed below it and collapse when the viewport narrows
 * past it.
 */
const NARROW = "(max-width: 48rem)";
/** A narrow viewport, or a touchscreen as the primary pointer. */
const MOBILE = `${NARROW}, (pointer: coarse)`;

export function LayoutProvider(props: LayoutProviderProps) {
  const { children } = props;
  const { width: windowWidth } = useWindowSize();
  const isNarrow = useMatchMedia(NARROW);
  const sidebarIsOpen = Cell.source(!isNarrow.get());
  const stored = Number.parseInt(readStorageItem("local", SIDEBAR_WIDTH_KEY) ?? "", 10);
  const sidebarWidth = Cell.source<number | null>(Number.isNaN(stored) ? null : stored);
  const sidebarResizing = Cell.source(false);
  const rightPanelWidth = Cell.source<number | null>(null);
  const sidebarIsModal = Cell.derived(() => isNarrow.get() && sidebarIsOpen.get());
  const effectiveSidebarWidth = Cell.derived(() => {
    const viewport = windowWidth.get();
    if (isNarrow.get()) {
      return Math.min(SIDEBAR_DRAWER_MAX_WIDTH_PX, viewport * SIDEBAR_DRAWER_VIEWPORT_SHARE);
    }
    const dragged = sidebarWidth.get();
    if (dragged === null) {
      return Math.min(SIDEBAR_DEFAULT_WIDTH_PX, viewport * SIDEBAR_DEFAULT_VIEWPORT_SHARE);
    }
    return Math.min(dragged, viewport * SIDEBAR_MAX_VIEWPORT_SHARE);
  });
  const dockedSidebarWidth = Cell.derived(() =>
    isNarrow.get() || !sidebarIsOpen.get() ? 0 : effectiveSidebarWidth.get(),
  );
  const effectiveRightPanelWidth = Cell.derived(() => {
    const viewport = windowWidth.get();
    const dragged = rightPanelWidth.get();
    if (dragged === null) {
      return Math.min(RIGHT_PANEL_DEFAULT_WIDTH_PX, viewport * RIGHT_PANEL_DEFAULT_VIEWPORT_SHARE);
    }
    return Math.min(dragged, viewport * RIGHT_PANEL_MAX_VIEWPORT_SHARE);
  });
  const stageWidth = Cell.derived(() => Math.max(0, windowWidth.get() - dockedSidebarWidth.get()));
  // Save once a drag ends, and on reset, rather than on every pointer move.
  const saveSidebarWidth = () => {
    const width = sidebarWidth.peek();
    writeStorageItem("local", SIDEBAR_WIDTH_KEY, width === null ? null : String(width));
  };
  sidebarResizing.listen((resizing) => {
    if (!resizing) saveSidebarWidth();
  });
  sidebarWidth.listen(() => {
    if (!sidebarResizing.peek()) saveSidebarWidth();
  });
  const layout: LayoutState = {
    sidebarIsOpen,
    sidebarIsModal,
    sidebarWidth,
    effectiveSidebarWidth,
    dockedSidebarWidth,
    sidebarResizing,
    searchOpen: Cell.source(false),
    rightPanelWidth,
    effectiveRightPanelWidth,
    stageWidth,
    isNarrow,
    isMobile: useMatchMedia(MOBILE),
    isCoarsePointer: useMatchMedia("(pointer: coarse)"),
    prefersReducedMotion: useMatchMedia("(prefers-reduced-motion: reduce)"),
  };
  isNarrow.listen((narrow) => {
    if (narrow) sidebarIsOpen.set(false);
  });
  return <LayoutScope.Provider value={layout}>{children}</LayoutScope.Provider>;
}

export function useLayout() {
  return useScopeContext(LayoutScope);
}
