import { Cell, createScope, type SourceCell, useScopeContext } from "retend";
import { useMatchMedia } from "retend-utils/hooks";
import type { JSX } from "retend/jsx-runtime";

import { readStorageItem, writeStorageItem } from "@/platform/host";

const SIDEBAR_WIDTH_KEY = "squire:sidebar-width:v1";
/** Dragged sidebar width bounds: fixed pixels, and never more than this share of the window. */
export const SIDEBAR_MIN_WIDTH_PX = 200;
export const SIDEBAR_MAX_WIDTH_PX = 440;
export const SIDEBAR_MAX_VIEWPORT_SHARE = 0.45;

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
  /** True while the user is dragging the sidebar edge handle. */
  sidebarResizing: SourceCell<boolean>;
  /** Whether the chat search palette is open. */
  searchOpen: SourceCell<boolean>;
  /** Side panel width once dragged; null keeps the shared default. */
  rightPanelWidth: SourceCell<string | null>;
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
  const isNarrow = useMatchMedia(NARROW);
  const sidebarIsOpen = Cell.source(!isNarrow.get());
  const stored = Number.parseInt(readStorageItem("local", SIDEBAR_WIDTH_KEY) ?? "", 10);
  const sidebarWidth = Cell.source<number | null>(Number.isNaN(stored) ? null : stored);
  const sidebarResizing = Cell.source(false);
  const sidebarIsModal = Cell.derived(() => isNarrow.get() && sidebarIsOpen.get());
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
    sidebarResizing,
    searchOpen: Cell.source(false),
    rightPanelWidth: Cell.source<string | null>(null),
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
