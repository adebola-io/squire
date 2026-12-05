import { Cell, createUnique, If, onConnected, type SourceCell } from "retend";
import { Teleport } from "retend-web";
import type { JSX } from "retend/jsx-runtime";
import { Icon, type IconName } from "squire-ui";

import { AppLink } from "@/components/ui/AppLink";
import { MobileSheet, SheetAction } from "@/components/ui/MobileSheet/MobileSheet";
import { optionsMenuClasses } from "@/components/ui/OptionsMenu";
import { LOCAL_DEVICE, refKey, type DeviceId } from "@/platform/deviceScope";
import { splitPath, useChat } from "@/scopes/ChatScope";
import type { ConversationRow } from "@/scopes/conversationSync";
import { useLayout } from "@/scopes/LayoutScope";
import type { SplitGroup } from "@/scopes/splitChatStore";

import type { ChatDragController } from "./chatDrag";
import { MenuPointAnchor, useMenuAnchor, type MenuAnchor } from "./HistoryMenuAnchor";

import classes from "./Chat.module.css";

const LONG_PRESS_MS = 500;
const LONG_PRESS_SLOP = 10;

interface Point {
  x: number;
  y: number;
}
interface Press extends Point {
  id: number;
}

type MenuItem = SourceCell<HTMLButtonElement | null>;

interface SplitRowMenuProps {
  children: JSX.Children;
  title: Cell<string>;
  pinned: Cell<boolean>;
  triggerRef: Cell<HTMLElement | null>;
  onTogglePin: () => void;
  onSeparate: () => void;
}

function useSplitMenu(triggerRef: Cell<HTMLElement | null>) {
  const row = Cell.source<HTMLDivElement | null>(null);
  const content = Cell.source<HTMLDivElement | null>(null);
  const pinButton: MenuItem = Cell.source(null);
  const separateButton: MenuItem = Cell.source(null);
  const open = Cell.source(false);
  const sheetOpen = Cell.source(false);
  const { anchor, isRowAnchor, pointAnchor } = useMenuAnchor();
  const { isMobile, sidebarIsModal } = useLayout();
  let focused: MenuItem = pinButton;
  let press: Press | null = null;
  let pressTimer: ReturnType<typeof setTimeout> | undefined;
  let suppressClick = false;

  const stopPress = () => {
    clearTimeout(pressTimer);
    pressTimer = undefined;
    press = null;
  };
  const close = () => {
    Cell.batch(() => {
      open.set(false);
      sheetOpen.set(false);
      anchor.set(null);
    });
  };
  const openMenu = (nextAnchor: MenuAnchor) => {
    if (isMobile.get()) {
      sheetOpen.set(true);
      return;
    }
    Cell.batch(() => {
      anchor.set(nextAnchor);
      open.set(true);
    });
  };
  const openAt = (x: number, y: number) => openMenu({ kind: "point", x, y });
  const openAtRow = () => openMenu({ kind: "row" });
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

  const items: MenuItem[] = [pinButton, separateButton];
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
    focusItem(pinButton);
    return () => menu.removeEventListener("toggle", onToggle);
  });

  return {
    row,
    content,
    pinButton,
    separateButton,
    open,
    sheetOpen,
    isRowAnchor,
    pointAnchor,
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

/** Context menu / mobile sheet for a sidebar split row: Pin/Unpin split and Separate chats. */
function SplitRowMenu(props: SplitRowMenuProps) {
  const { children, title, pinned, triggerRef, onTogglePin, onSeparate } = props;
  const menu = useSplitMenu(triggerRef);
  const pinIcon = Cell.derived<IconName>(() => (pinned.get() ? "pinOff" : "pin"));
  const pinLabel = Cell.derived(() => (pinned.get() ? "Unpin split" : "Pin split"));
  const run = (action: () => void) => () => {
    menu.close();
    action();
  };

  return (
    <>
      <div
        ref={menu.row}
        data-menu-anchor={menu.isRowAnchor}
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
        <Teleport to={menu.portalTarget()}>
          <MenuPointAnchor point={menu.pointAnchor} />
          <div
            ref={menu.content}
            popover="auto"
            role="menu"
            aria-label={title}
            class={[optionsMenuClasses.surface, classes.historyActionsMenu]}
            onKeyDown={menu.handleMenuKeys}
          >
            <button
              ref={menu.pinButton}
              type="button"
              role="menuitem"
              class={optionsMenuClasses.item}
              onFocus={menu.trackFocus(menu.pinButton)}
              onClick={run(onTogglePin)}
            >
              <Icon name={pinIcon} aria-hidden="true" />
              {pinLabel}
            </button>
            <button
              ref={menu.separateButton}
              type="button"
              role="menuitem"
              data-tone="danger"
              class={optionsMenuClasses.item}
              onFocus={menu.trackFocus(menu.separateButton)}
              onClick={run(onSeparate)}
            >
              <Icon name="cancel" aria-hidden="true" />
              Separate chats
            </button>
          </div>
        </Teleport>
      ))}
      <MobileSheet
        id="split-actions"
        label={title}
        open={menu.sheetOpen}
        onOpenChange={(next) => menu.sheetOpen.set(next)}
      >
        <SheetAction start={<Icon name={pinIcon} aria-hidden="true" />} onClick={run(onTogglePin)}>
          {pinLabel}
        </SheetAction>
        <SheetAction
          start={<Icon name="cancel" aria-hidden="true" />}
          tone="danger"
          onClick={run(onSeparate)}
        >
          Separate chats
        </SheetAction>
      </MobileSheet>
    </>
  );
}

interface SplitHistoryRowProps {
  initial: SplitGroup;
  splitGroups: Cell<SplitGroup[]>;
  conversations: Cell<ConversationRow[]>;
  offlineDevices: Cell<Set<DeviceId>>;
  drag: ChatDragController;
}

/** Persistent horizontal split-group row in the chat sidebar. */
export const SplitHistoryRow = createUnique<SplitHistoryRowProps>((props) => {
  const { initial, splitGroups, conversations, offlineDevices, drag } = props.get();
  const { activeSplitId, setSplitPinned, separateSplit } = useChat();
  const rowRef = Cell.source<HTMLElement | null>(null);

  const group = Cell.derived(
    () => splitGroups.get().find((candidate) => candidate.id === initial.id) ?? initial,
  );
  const isSelected = Cell.derived(() => activeSplitId.get() === initial.id);
  const ariaCurrent = Cell.derived(() => (isSelected.get() ? "page" : undefined));
  const isPinned = Cell.derived(() => group.get().pinnedAt !== null);
  const isDragging = Cell.derived(() => drag.hiddenKey.get() === `split:${initial.id}`);
  const splitIcon = Cell.derived<IconName>(() => {
    const panes = group.get().refs.length;
    if (panes >= 4) return "splitFour";
    return panes === 3 ? "splitThree" : "splitTwo";
  });

  const title = Cell.derived(() => {
    const current = group.get();
    const list = conversations.get();
    return current.refs
      .map((ref) => {
        const key = refKey(ref);
        const match = list.find((item) => item.key === key);
        return match?.conversation.title || "New Chat";
      })
      .join(", ");
  });

  const subtitle = Cell.derived(() => `Split · ${group.get().refs.length} chats`);
  const actionsTitle = Cell.derived(() => `Actions for ${title.get()}`);

  const isRunning = Cell.derived(() => {
    const current = group.get();
    const list = conversations.get();
    const offline = offlineDevices.get();
    return current.refs.some((ref) => {
      if (ref.device !== LOCAL_DEVICE && offline.has(ref.device)) return false;
      const key = refKey(ref);
      return list.find((item) => item.key === key)?.conversation.executionStatus === "running";
    });
  });

  const href = splitPath(initial.id);
  const togglePin = () => setSplitPinned(initial.id, !isPinned.peek());
  const separate = () => separateSplit(initial.id);

  const handlePointerDown = (event: PointerEvent) => {
    drag.onSplitPointerDown(group.get(), title.get(), subtitle.get(), isSelected.get(), event);
  };
  const handleSeparatePointerDown = (event: PointerEvent) => event.stopPropagation();
  const handleSeparateClick = (event: MouseEvent) => {
    event.preventDefault();
    event.stopPropagation();
    separate();
  };

  return (
    <div data-dragging={isDragging} data-split-row class={classes.historyItem}>
      <SplitRowMenu
        title={actionsTitle}
        pinned={isPinned}
        triggerRef={rowRef}
        onTogglePin={togglePin}
        onSeparate={separate}
      >
        <AppLink
          ref={rowRef}
          href={href}
          data-selected={isSelected}
          aria-current={ariaCurrent}
          draggable="false"
          class={[classes.historyButton, classes.splitHistoryButton]}
          onDragStart={(event) => event.preventDefault()}
          onPointerDown={handlePointerDown}
        >
          <span title={title} class={classes.historyTitle}>
            <Icon name={splitIcon} aria-hidden="true" class={classes.splitRowIcon} />
            <span class={classes.historyTitleText}>{title}</span>
            <span class={classes.historyIndicators}>
              {If(isRunning, () => (
                <span title="Working" class={classes.historyStatus}>
                  <Icon name="spinner" aria-hidden="true" class={classes.historySpinner} />
                  <span class={classes.srOnly}>Working</span>
                </span>
              ))}
            </span>
          </span>
          <span class={[classes.historyPreview, classes.splitRowSubtitle]}>{subtitle}</span>
        </AppLink>
      </SplitRowMenu>
      <button
        type="button"
        title="Separate chats"
        aria-label="Separate chats"
        class={classes.splitSeparateBtn}
        onPointerDown={handleSeparatePointerDown}
        onClick={handleSeparateClick}
      >
        <Icon name="cancel" aria-hidden="true" />
      </button>
    </div>
  );
});
