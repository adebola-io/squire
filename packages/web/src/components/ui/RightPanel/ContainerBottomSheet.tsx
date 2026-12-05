import { Cell, onSetup } from "retend";
import { useWindowEventListener, useWindowSize } from "retend-utils/hooks";
import type { JSX } from "retend/jsx-runtime";
import { FadeScroll, Icon } from "squire-ui";

import classes from "./RightPanel.module.css";

const DISMISS_DISTANCE_PX = 80;
const DISMISS_RATIO = 0.28;
const DISMISS_VELOCITY_PX_MS = 0.45;

export interface ContainerBottomSheetProps {
  children: JSX.Children;
  open: Cell<boolean>;
  title: Cell<string>;
  active?: Cell<boolean>;
  onClose: () => void;
  onElementChange?: (element: HTMLElement | null) => void;
  onSurfaceChange?: (surface: HTMLElement | null) => void;
}

function useBottomSheetState(props: ContainerBottomSheetProps) {
  const { open, active, onClose, onElementChange, onSurfaceChange } = props;
  const { height: windowHeight } = useWindowSize();
  const scrimRef = Cell.source<HTMLDivElement | null>(null);
  const sheetRef = Cell.source<HTMLElement | null>(null);
  const dragY = Cell.source(0);
  const dragging = Cell.source(false);

  let dragPointerId: number | null = null;
  let startY = 0;
  let lastY = 0;
  let lastTime = 0;
  let velocity = 0;

  const dragTranslate = Cell.derived(() => {
    const y = dragY.get();
    return y > 0 ? `0 ${y}px` : undefined;
  });

  const onDragStart = (event: PointerEvent) => {
    if (event.button !== 0 || !event.isPrimary) return;
    dragPointerId = event.pointerId;
    startY = event.clientY;
    lastY = event.clientY;
    lastTime = event.timeStamp;
    velocity = 0;
    (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
    dragging.set(true);
  };

  const onDragMove = (event: PointerEvent) => {
    if (dragPointerId !== event.pointerId || !dragging.peek()) return;
    const dy = Math.max(0, event.clientY - startY);
    const dt = event.timeStamp - lastTime;
    if (dt > 0) velocity = (event.clientY - lastY) / dt;
    lastY = event.clientY;
    lastTime = event.timeStamp;
    dragY.set(dy);
  };

  const finishDrag = (event: PointerEvent, cancelled: boolean) => {
    if (dragPointerId !== event.pointerId) return;
    const handle = event.currentTarget as HTMLElement;
    if (handle.hasPointerCapture(event.pointerId)) {
      handle.releasePointerCapture(event.pointerId);
    }
    dragPointerId = null;
    const dy = dragY.peek();
    const dismissDistance = Math.min(DISMISS_DISTANCE_PX, windowHeight.peek() * DISMISS_RATIO);
    const shouldClose = !cancelled && (dy > dismissDistance || velocity > DISMISS_VELOCITY_PX_MS);
    Cell.batch(() => {
      dragging.set(false);
      dragY.set(0);
    });
    if (shouldClose) onClose();
  };

  const onDragEnd = (event: PointerEvent) => finishDrag(event, false);
  const onDragCancel = (event: PointerEvent) => finishDrag(event, true);

  const onLostPointerCapture = () => {
    if (dragPointerId === null) return;
    dragPointerId = null;
    Cell.batch(() => {
      dragging.set(false);
      dragY.set(0);
    });
  };

  const handleScrimClick = (event: MouseEvent) => {
    if (event.target === event.currentTarget) onClose();
  };

  scrimRef.listen((node) => onElementChange?.(node));
  sheetRef.listen((node) => onSurfaceChange?.(node));
  open.listen((isOpen) => {
    if (isOpen) {
      Cell.batch(() => {
        dragY.set(0);
        dragging.set(false);
      });
    }
  });
  onSetup(() => () => {
    onElementChange?.(null);
    onSurfaceChange?.(null);
  });

  useWindowEventListener("keydown", (event) => {
    // Whatever handled Escape first (a menu, a popover, a field) keeps it.
    if (event.key !== "Escape" || event.defaultPrevented || !open.peek()) return;
    if (active !== undefined && !active.peek()) return;
    event.preventDefault();
    onClose();
  });

  return {
    scrimRef,
    sheetRef,
    dragging,
    dragTranslate,
    onDragStart,
    onDragMove,
    onDragEnd,
    onDragCancel,
    onLostPointerCapture,
    handleScrimClick,
  };
}

/**
 * Pane-scoped bottom sheet rendered inside the pane's own `position: relative; overflow: hidden;
 * isolation: isolate` stacking context (never top-layer `showModal()`), so neighboring split panes
 * remain completely unobstructed and interactive.
 */
export function ContainerBottomSheet(props: ContainerBottomSheetProps) {
  const { children, open, title, onClose } = props;
  const sheet = useBottomSheetState(props);
  const noop = () => {};

  return (
    <div
      ref={sheet.scrimRef}
      data-right-panel
      data-open={open}
      class={classes.sheetLayer}
      onClick={sheet.handleScrimClick}
    >
      <section
        ref={sheet.sheetRef}
        role="dialog"
        aria-modal="false"
        aria-label={title}
        data-open={open}
        data-dragging={sheet.dragging}
        class={classes.bottomSheet}
        style={{ translate: sheet.dragTranslate }}
      >
        <div
          class={classes.sheetDragZone}
          onPointerDown={sheet.onDragStart}
          onPointerMove={sheet.onDragMove}
          onPointerUp={sheet.onDragEnd}
          onPointerCancel={sheet.onDragCancel}
          onLostPointerCapture={sheet.onLostPointerCapture}
        >
          <div aria-hidden="true" class={classes.sheetHandleRow}>
            <span class={classes.sheetHandle} />
          </div>
          <div class={classes.bottomSheetHeader}>
            <span class={classes.bottomSheetTitle}>{title}</span>
            <button
              type="button"
              title="Close panel"
              aria-label="Close panel"
              class={classes.rightPanelCloseBtn}
              onPointerDown--stop={noop}
              onClick={onClose}
            >
              <Icon name="cancel" aria-hidden="true" />
            </button>
          </div>
        </div>
        <FadeScroll class={classes.bottomSheetContent}>{children}</FadeScroll>
      </section>
    </div>
  );
}
