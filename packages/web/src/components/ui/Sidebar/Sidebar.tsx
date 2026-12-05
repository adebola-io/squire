import { Cell, onConnected } from "retend";
import { useWindowSize } from "retend-utils/hooks";
import { useCurrentRoute } from "retend/router";
import { Icon } from "squire-ui";

import { SidebarItems } from "@/components/ui/Sidebar/SidebarItems";
import { isMacOS } from "@/platform/host";
import {
  SIDEBAR_MAX_VIEWPORT_SHARE,
  SIDEBAR_MAX_WIDTH_PX,
  SIDEBAR_MIN_WIDTH_PX,
  useLayout,
} from "@/scopes/LayoutScope";
import { useEdgeResize } from "@/utils/hooks";

import { mountSidebar } from "./sidebarRuntime";

import classes from "./Sidebar.module.css";

/** Search, plus Close on mobile, where the sidebar is a drawer. */
function SidebarHeaderActions() {
  const { sidebarIsOpen, searchOpen, isNarrow } = useLayout();
  const searchTitle = isMacOS() ? "Search chats (⌘K)" : "Search chats (Ctrl+K)";
  const close = () => sidebarIsOpen.set(false);
  const handleSearch = () => {
    if (isNarrow.peek()) close();
    searchOpen.set(true);
  };

  return (
    <div class={classes.sidebarHeaderActions}>
      <button
        type="button"
        aria-label="Search chats"
        title={searchTitle}
        class={classes.sidebarHeaderButton}
        onClick={handleSearch}
      >
        <Icon name="search" aria-hidden="true" />
      </button>
      <button
        type="button"
        aria-label="Close navigation"
        class={[classes.sidebarHeaderButton, classes.mobileCloseButton]}
        onClick={close}
      >
        <Icon name="cancel" aria-hidden="true" />
      </button>
    </div>
  );
}

/** Desktop sidebar stays in the layout. On mobile the same contents open as a modal drawer. */
export function Sidebar() {
  const {
    sidebarIsOpen,
    sidebarWidth,
    effectiveSidebarWidth,
    sidebarResizing,
    isNarrow,
    prefersReducedMotion,
  } = useLayout();
  const { width: windowWidth } = useWindowSize();
  const route = useCurrentRoute();
  const dialog = Cell.source<HTMLDialogElement | null>(null);
  const panel = Cell.source<HTMLElement | null>(null);
  const swiping = Cell.source(false);
  const contentHidden = Cell.source(!sidebarIsOpen.peek());
  const progress = Cell.source<string | undefined>(undefined);
  const panelTransform = Cell.source<string | undefined>(undefined);
  const resize = useEdgeResize({
    currentWidth: () => effectiveSidebarWidth.peek(),
    edge: "right",
    // Stop where the CSS cap would, so dragging never runs past what the window shows.
    limits: () => ({
      min: SIDEBAR_MIN_WIDTH_PX,
      max: Math.min(SIDEBAR_MAX_WIDTH_PX, windowWidth.peek() * SIDEBAR_MAX_VIEWPORT_SHARE),
    }),
    onResize: (width) => sidebarWidth.set(width),
    resizing: sidebarResizing,
  });
  const sidebarIsClosed = Cell.derived(() => !sidebarIsOpen.get());
  const close = () => sidebarIsOpen.set(false);
  const onCancel = (event: Event) => {
    event.preventDefault();
    if (sidebarIsOpen.get()) close();
    else dialog.get()?.close();
  };
  const onBackdropClick = (event: MouseEvent) => {
    if (event.target === dialog.get()) close();
  };

  // The aside's ref is set when it is created, before its dialog connects.
  onConnected(dialog, (element) => {
    return mountSidebar({
      element,
      panel: panel.get()!,
      drawerWidth: effectiveSidebarWidth,
      sidebarIsOpen,
      isNarrow,
      prefersReducedMotion,
      swiping,
      contentHidden,
      progress,
      panelTransform,
      subscribeRoute: (listener) => route.listen(listener),
    });
  });

  return (
    <dialog
      ref={dialog}
      id="squire-navigation"
      data-is-closed={sidebarIsClosed}
      data-resizing={sidebarResizing}
      data-swiping={swiping}
      data-sidebar-hidden={contentHidden}
      aria-label="Navigation"
      class={classes.sidebarContainer}
      onCancel={onCancel}
      onClick={onBackdropClick}
      style={{ "--sidebar-progress": progress }}
    >
      <aside ref={panel} class={classes.sidebar} style={{ transform: panelTransform }}>
        <SidebarHeaderActions />
        <SidebarItems />
        {/* Pointer-only, like the side panel's handle; double-click restores the default. */}
        <div
          aria-hidden="true"
          class={classes.sidebarResizeHandle}
          onPointerDown={resize.onPointerDown}
          onPointerMove={resize.onPointerMove}
          onPointerUp={resize.stopResize}
          onPointerCancel={resize.stopResize}
          onLostPointerCapture={resize.onLostPointerCapture}
          onDblClick={() => sidebarWidth.set(null)}
        />
      </aside>
    </dialog>
  );
}
