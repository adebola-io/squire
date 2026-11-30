import { Cell, If, onConnected, type SourceCell } from "retend";
import { useWindowSize } from "retend-utils/hooks";
import { Teleport } from "retend-web";
import type { JSX } from "retend/jsx-runtime";
import { Icon, type IconName } from "squire-ui";

import { ErrorToast } from "@/components/ui/ErrorToast";
import { MobileSheet, SheetAction } from "@/components/ui/MobileSheet/MobileSheet";
import { optionsMenuClasses } from "@/components/ui/OptionsMenu";
import { useLayout } from "@/scopes/LayoutScope";

import classes from "./Chat.module.css";

const LONG_PRESS_MS = 500;
const LONG_PRESS_SLOP = 10;
const EDGE_PADDING = 8;

interface Point {
  x: number;
  y: number;
}
interface MenuSize {
  width: number;
  height: number;
}
interface Press extends Point {
  id: number;
}

interface HistoryRowMenuProps {
  /** Row content that opens the actions menu on right-click, long-press, or Shift+F10. */
  children: JSX.Children;
  /** "Actions for <chat title>". */
  title: Cell<string>;
  /** Whether the chat is currently pinned. */
  pinned: Cell<boolean>;
  /** Whether a pin/unpin request is in flight. */
  pinPending: Cell<boolean>;
  error: Cell<Error | null>;
  /** Focusable trigger element to restore focus to when closing via Escape. */
  triggerRef: Cell<HTMLElement | null>;
  onTogglePin: () => void;
  onRename: () => void;
  onDelete: () => void;
}

type MenuItem = SourceCell<HTMLButtonElement | null>;

function useHistoryMenu(pinPending: Cell<boolean>, triggerRef: Cell<HTMLElement | null>) {
  const row = Cell.source<HTMLDivElement | null>(null);
  const content = Cell.source<HTMLDivElement | null>(null);
  const pinButton: MenuItem = Cell.source(null);
  const renameButton: MenuItem = Cell.source(null);
  const deleteButton: MenuItem = Cell.source(null);
  const open = Cell.source(false);
  const sheetOpen = Cell.source(false);
  const point = Cell.source<Point>({ x: 0, y: 0 });
  const menuSize = Cell.source<MenuSize>({ width: 0, height: 0 });
  const { isMobile, sidebarIsModal } = useLayout();
  const { width: viewportWidth, height: viewportHeight } = useWindowSize();
  // The item that last took focus, so arrow keys move on from it.
  let focused: MenuItem = pinButton;
  let press: Press | null = null;
  let pressTimer: ReturnType<typeof setTimeout> | undefined;
  let suppressClick = false;

  const clampPos = (coord: number, viewport: number, size: number) =>
    `${Math.min(Math.max(coord, EDGE_PADDING), Math.max(EDGE_PADDING, viewport - size - EDGE_PADDING))}px`;
  const left = Cell.derived(() =>
    clampPos(point.get().x, viewportWidth.get(), menuSize.get().width),
  );
  const top = Cell.derived(() =>
    clampPos(point.get().y, viewportHeight.get(), menuSize.get().height),
  );

  const stopPress = () => {
    clearTimeout(pressTimer);
    pressTimer = undefined;
    press = null;
  };
  const close = () => {
    Cell.batch(() => {
      open.set(false);
      sheetOpen.set(false);
    });
  };
  const openAt = (x: number, y: number) => {
    if (isMobile.get()) {
      sheetOpen.set(true);
      return;
    }
    Cell.batch(() => {
      point.set({ x, y });
      open.set(true);
    });
  };
  const openAtRow = () => {
    const rect = row.peek()?.getBoundingClientRect();
    if (rect) openAt(rect.left, rect.bottom);
  };
  const onContextMenu = (event: MouseEvent) => {
    event.preventDefault();
    stopPress();
    if (event.clientX || event.clientY) openAt(event.clientX, event.clientY);
    else openAtRow();
  };
  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key !== "ContextMenu" && !(event.shiftKey && event.key === "F10")) return;
    event.preventDefault();
    openAtRow();
  };
  const onPointerDown = (event: PointerEvent) => {
    if (event.pointerType === "mouse" || !event.isPrimary) return;
    stopPress();
    suppressClick = false;
    press = { id: event.pointerId, x: event.clientX, y: event.clientY };
    pressTimer = setTimeout(() => {
      const start = press;
      if (!start) return;
      suppressClick = true;
      openAt(start.x, start.y);
      pressTimer = undefined;
    }, LONG_PRESS_MS);
  };
  const onPointerMove = (event: PointerEvent) => {
    if (!press || press.id !== event.pointerId) return;
    if (
      Math.abs(event.clientX - press.x) > LONG_PRESS_SLOP ||
      Math.abs(event.clientY - press.y) > LONG_PRESS_SLOP
    )
      stopPress();
  };
  const onPointerUp = (event: PointerEvent) => {
    if (press?.id !== event.pointerId) return;
    stopPress();
    if (suppressClick) event.preventDefault();
  };
  const onPointerCancel = () => stopPress();

  const enabledItems = (): MenuItem[] => {
    const items: MenuItem[] = [];
    if (!pinPending.peek()) items.push(pinButton);
    items.push(renameButton, deleteButton);
    return items;
  };
  const focusItem = (item: MenuItem) => {
    focused = item;
    item.peek()?.focus();
  };
  const trackFocus = (item: MenuItem) => () => {
    focused = item;
  };

  const handleMenuKeys = (event: KeyboardEvent) => {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      close();
      triggerRef.peek()?.focus();
      return;
    }
    if (!["ArrowUp", "ArrowDown", "Home", "End"].includes(event.key)) return;
    event.preventDefault();
    const items = enabledItems();
    // A focused item that has since been disabled counts as the first.
    const current = Math.max(0, items.indexOf(focused));
    const next =
      event.key === "Home"
        ? 0
        : event.key === "End"
          ? items.length - 1
          : (current + (event.key === "ArrowDown" ? 1 : -1) + items.length) % items.length;
    focusItem(items[next]);
  };

  onConnected(row, (element) => {
    // A completed long-press must not activate the link under the menu.
    const interceptClick = (event: MouseEvent) => {
      if (!suppressClick) return;
      suppressClick = false;
      event.preventDefault();
      event.stopImmediatePropagation();
    };
    element.addEventListener("click", interceptClick, true);
    return () => {
      stopPress();
      element.removeEventListener("click", interceptClick, true);
    };
  });
  onConnected(content, (menu) => {
    const onToggle = (event: Event) => {
      if ((event as ToggleEvent).newState === "closed") close();
    };
    menu.addEventListener("toggle", onToggle);
    menu.showPopover();
    menuSize.set({ width: menu.offsetWidth, height: menu.offsetHeight });
    focusItem(enabledItems()[0] ?? renameButton);
    return () => menu.removeEventListener("toggle", onToggle);
  });

  return {
    row,
    content,
    pinButton,
    pinPending,
    renameButton,
    deleteButton,
    open,
    sheetOpen,
    left,
    top,
    portalTarget: () => (sidebarIsModal.peek() ? "#squire-navigation" : "body"),
    close,
    trackFocus,
    onContextMenu,
    onKeyDown,
    onPointerDown,
    onPointerMove,
    onPointerUp,
    onPointerCancel,
    handleMenuKeys,
  };
}

type HistoryMenu = ReturnType<typeof useHistoryMenu>;

interface MenuItemsProps {
  menu: HistoryMenu;
  title: Cell<string>;
  pinIcon: Cell<IconName>;
  pinLabel: Cell<string>;
  onTogglePin: () => void;
  onRename: () => void;
  onDelete: () => void;
}

function DesktopHistoryMenu(props: MenuItemsProps) {
  const { menu, title, pinIcon, pinLabel, onTogglePin, onRename, onDelete } = props;
  const run = (action: () => void) => () => {
    menu.close();
    action();
  };
  return (
    <Teleport to={menu.portalTarget()}>
      <div
        ref={menu.content}
        popover="auto"
        role="menu"
        aria-label={title}
        class={[optionsMenuClasses.surface, classes.historyActionsMenu]}
        onKeyDown={menu.handleMenuKeys}
        style={{ left: menu.left, top: menu.top }}
      >
        <button
          ref={menu.pinButton}
          type="button"
          role="menuitem"
          disabled={menu.pinPending}
          class={optionsMenuClasses.item}
          onFocus={menu.trackFocus(menu.pinButton)}
          onClick={run(onTogglePin)}
        >
          <Icon name={pinIcon} aria-hidden="true" />
          {pinLabel}
        </button>
        <button
          ref={menu.renameButton}
          type="button"
          role="menuitem"
          class={optionsMenuClasses.item}
          onFocus={menu.trackFocus(menu.renameButton)}
          onClick={run(onRename)}
        >
          <Icon name="edit" aria-hidden="true" />
          Rename
        </button>
        <button
          ref={menu.deleteButton}
          type="button"
          role="menuitem"
          data-tone="danger"
          class={optionsMenuClasses.item}
          onFocus={menu.trackFocus(menu.deleteButton)}
          onClick={run(onDelete)}
        >
          <Icon name="trash" aria-hidden="true" />
          Delete chat
        </button>
      </div>
    </Teleport>
  );
}

/** Chat actions: a context menu on desktop, a bottom sheet on phones. */
export function HistoryRowMenu(props: HistoryRowMenuProps) {
  const {
    children,
    title,
    pinned,
    pinPending,
    error,
    triggerRef,
    onTogglePin,
    onRename,
    onDelete,
  } = props;
  const menu = useHistoryMenu(pinPending, triggerRef);
  const pinIcon = Cell.derived<IconName>(() => (pinned.get() ? "pinOff" : "pin"));
  const pinLabel = Cell.derived(() => (pinned.get() ? "Unpin" : "Pin"));
  const run = (action: () => void) => () => {
    menu.close();
    action();
  };
  return (
    <>
      <div
        ref={menu.row}
        class={classes.historyMenuTrigger}
        onContextMenu={menu.onContextMenu}
        onKeyDown={menu.onKeyDown}
        onPointerDown={menu.onPointerDown}
        onPointerMove={menu.onPointerMove}
        onPointerUp={menu.onPointerUp}
        onPointerCancel={menu.onPointerCancel}
      >
        {children}
      </div>
      {If(menu.open, () => (
        <DesktopHistoryMenu
          menu={menu}
          title={title}
          pinIcon={pinIcon}
          pinLabel={pinLabel}
          onTogglePin={onTogglePin}
          onRename={onRename}
          onDelete={onDelete}
        />
      ))}
      <MobileSheet
        id="chat-actions"
        label={title}
        open={menu.sheetOpen}
        onOpenChange={(next) => menu.sheetOpen.set(next)}
      >
        <SheetAction
          start={<Icon name={pinIcon} aria-hidden="true" />}
          disabled={pinPending}
          onClick={run(onTogglePin)}
        >
          {pinLabel}
        </SheetAction>
        <SheetAction start={<Icon name="edit" aria-hidden="true" />} onClick={run(onRename)}>
          Rename
        </SheetAction>
        <SheetAction
          start={<Icon name="trash" aria-hidden="true" />}
          tone="danger"
          onClick={run(onDelete)}
        >
          Delete chat
        </SheetAction>
      </MobileSheet>
      <ErrorToast error={error} />
    </>
  );
}
