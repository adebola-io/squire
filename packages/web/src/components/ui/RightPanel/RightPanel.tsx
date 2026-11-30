import { Cell, For, If, onConnected, onSetup } from "retend";
import { useResizeObserver } from "retend-utils/hooks";
import { JSX } from "retend/jsx-runtime";
import { FadeScroll, Icon } from "squire-ui";

import { LoadingState } from "@/components/ui/LoadingState";
import { useLayout } from "@/scopes/LayoutScope";
import { useEdgeResize } from "@/utils/hooks";
import { errorMessage } from "@/utils/misc";

import { ContainerBottomSheet } from "./ContainerBottomSheet";

import classes from "./RightPanel.module.css";

/** Container inline width threshold (in rem) above which the inspector docks on the right. */
const SIDE_PANEL_THRESHOLD_REM = 58;

function sidePanelThresholdPx(): number {
  if (typeof window === "undefined" || typeof document === "undefined") return 928;
  const rootSize = Number.parseFloat(getComputedStyle(document.documentElement).fontSize);
  return SIDE_PANEL_THRESHOLD_REM * (Number.isFinite(rootSize) && rootSize > 0 ? rootSize : 16);
}

/**
 * Wait for panel CSS animations and transitions. Abort obsolete waits when the selection
 * changes.
 */
function waitForPanelMotion(
  element: HTMLElement,
  surface: HTMLElement | null,
  signal: AbortSignal,
): Promise<void> {
  return new Promise((resolve) => {
    let frame = 0;
    const done = () => {
      cancelAnimationFrame(frame);
      signal.removeEventListener("abort", done);
      resolve();
    };
    if (signal.aborted) {
      done();
      return;
    }
    signal.addEventListener("abort", done, { once: true });
    frame = requestAnimationFrame(() => {
      if (signal.aborted || !element.isConnected) {
        done();
        return;
      }
      // Apply `data-open` before querying active animations.
      void getComputedStyle(element).width;
      const animations = [element, surface]
        .flatMap((node) => node?.getAnimations() ?? [])
        .filter((animation) => animation.playState === "running");
      void Promise.allSettled(animations.map((animation) => animation.finished)).then(done);
    });
  });
}

interface RightPanelProps {
  children: JSX.Children;
  open: Cell<boolean>;
  title: Cell<string>;
  /** When true, always dock inside the parent flex row (container already measured >= 58rem). */
  scopedSide?: boolean;
  onClose: () => void;
  onElementChange?: (element: HTMLElement | null) => void;
  onSurfaceChange?: (surface: HTMLElement | null) => void;
}

function useRightPanelLifecycle(props: RightPanelProps) {
  const { open, scopedSide = false, onClose, onElementChange, onSurfaceChange } = props;
  const element = Cell.source<HTMLDialogElement | null>(null);
  const surface = Cell.source<HTMLDivElement | null>(null);
  const { rightPanelWidth, isNarrow } = useLayout();
  const resizing = Cell.source(false);
  const resize = {
    resizing,
    ...useEdgeResize({
      target: surface,
      edge: "left",
      limits: () => ({ min: 360, max: 720 }),
      onResize: (width) => rightPanelWidth.set(`${width}px`),
      resizing,
    }),
  };

  const onCancel = (event: Event) => {
    event.preventDefault();
    onClose();
  };

  element.listen((node) => onElementChange?.(node));
  surface.listen((node) => onSurfaceChange?.(node));
  onSetup(() => () => {
    onElementChange?.(null);
    onSurfaceChange?.(null);
  });

  onConnected(element, (dialog) => {
    const controller = new AbortController();
    const sync = () => {
      if (!scopedSide && isNarrow.get()) {
        if (open.get()) {
          if (!dialog.matches(":modal")) {
            if (dialog.open) dialog.close();
            dialog.showModal();
          }
        } else if (dialog.open) {
          // Keep the sheet in the top layer until its closing animation finishes.
          void waitForPanelMotion(dialog, surface.peek(), controller.signal).then(() => {
            if (!controller.signal.aborted && !open.get() && dialog.open) dialog.close();
          });
        }
      } else if (!dialog.open || dialog.matches(":modal")) {
        if (dialog.open) dialog.close();
        dialog.show();
      }
    };
    sync();
    const stopNarrow = isNarrow.listen(sync);
    const stopWatching = open.listen(sync);
    return () => {
      controller.abort();
      stopNarrow();
      stopWatching();
    };
  });

  return { element, surface, resize, onCancel };
}

export function RightPanel(props: RightPanelProps) {
  const { children, open, title, scopedSide = false, onClose } = props;
  const { element, surface, resize, onCancel } = useRightPanelLifecycle(props);
  const scopedSideAttr = scopedSide ? "true" : undefined;

  // Animate the outer layout width while keeping the inner surface at a fixed width.
  return (
    <dialog
      ref={element}
      aria-label={title}
      data-right-panel
      data-scoped-side={scopedSideAttr}
      data-open={open}
      data-resizing={resize.resizing}
      class={classes.rightPanel}
      onCancel={onCancel}
    >
      <div ref={surface} data-right-panel-surface class={classes.rightPanelSurface}>
        <div
          class={classes.rightPanelResizeHandle}
          onPointerDown={resize.onPointerDown}
          onPointerMove={resize.onPointerMove}
          onPointerUp={resize.stopResize}
          onPointerCancel={resize.stopResize}
          onLostPointerCapture={resize.onLostPointerCapture}
        />
        <div class={classes.rightPanelHeader}>
          <button
            type="button"
            aria-label="Back to conversation"
            class={classes.rightPanelBackBtn}
            onClick={onClose}
          >
            <Icon name="arrow" aria-hidden="true" />
          </button>
          <span class={classes.rightPanelTitle}>{title}</span>
          <button
            type="button"
            title="Close panel"
            aria-label="Close panel"
            class={classes.rightPanelCloseBtn}
            onClick={onClose}
          >
            <Icon name="cancel" aria-hidden="true" />
          </button>
        </div>
        <FadeScroll class={classes.rightPanelContent}>{children}</FadeScroll>
      </div>
    </dialog>
  );
}

/** Identity of the prepared content, independent of its DOM. */
export interface PanelContent {
  key: string;
  title: string;
  prepare: (signal: AbortSignal) => Promise<unknown>;
  render: (prepared: unknown) => JSX.Template;
}

/** Bind the prepared data type to its renderer. */
export function preparedPanel<T>(
  key: string,
  prepare: (signal: AbortSignal) => Promise<T>,
  render: (prepared: T) => JSX.Template,
  title = "Tool details",
): PanelContent {
  return { key, title, prepare, render: (prepared) => render(prepared as T) };
}

/** Panel content that needs no async preparation step. */
export function staticPanel(
  key: string,
  render: () => JSX.Template,
  title = "Details",
): PanelContent {
  return preparedPanel(
    key,
    () => Promise.resolve(null),
    () => render(),
    title,
  );
}

interface SidePanelProps {
  /** Selected panel content; null when closed. */
  content: Cell<PanelContent | null>;
  onClose: () => void;
  /**
   * Optional container element to observe. When provided, inline width >= 58rem renders the docked
   * right side panel, and < 58rem renders a bottom sheet scoped strictly inside that container.
   */
  container?: Cell<HTMLElement | null>;
  /** Whether to present inside `container` at all. When false the panel uses the window, as it
   * does without a container (defaults to true). */
  scoped?: Cell<boolean>;
  /** Whether Escape should close this panel (defaults to true). */
  active?: Cell<boolean>;
}

function useSidePanelState(props: SidePanelProps) {
  const { content, container, scoped } = props;
  const element = Cell.source<HTMLElement | null>(null);
  const surface = Cell.source<HTMLElement | null>(null);
  const animationReady = Cell.source(false);
  const shownKey = Cell.source<string | null>(null);
  const containerWidth = Cell.source<number | null>(
    container?.peek()?.getBoundingClientRect().width ?? null,
  );
  const selectedKey = Cell.derived(() => content.get()?.key ?? null);
  const selectedTitle = Cell.derived(() => content.get()?.title ?? "Tool details");
  const isOpen = Cell.derived(() => selectedKey.get() !== null);
  const presentation = Cell.derived<"viewport" | "side" | "bottom-sheet">(() => {
    if (container === undefined || scoped?.get() === false) return "viewport";
    const width = containerWidth.get();
    if (width === null) return "bottom-sheet";
    return width >= sidePanelThresholdPx() ? "side" : "bottom-sheet";
  });

  const present = Cell.derivedAsync(async (get, signal) => {
    if (get(isOpen)) return true;
    const panel = get(element);
    if (panel !== null) await waitForPanelMotion(panel, surface.peek(), signal);
    return false;
  });

  const slots = Cell.derivedAsync(async (get) =>
    (await get(present)) ? [{ key: get(presentation) }] : [],
  );

  const bodies = Cell.derivedAsync(async (get, signal) => {
    const key = get(selectedKey);
    if (key === null) {
      animationReady.set(false);
      // Preserve the last body for the entire closing animation.
      await get(present);
      if (!signal.aborted) shownKey.set(null);
      return [];
    }
    const panel = get(element);
    if (panel === null) return [];

    // Start expensive preparation after the opening animation finishes.
    await waitForPanelMotion(panel, surface.peek(), signal);
    if (signal.aborted) return [];
    animationReady.set(true);
    const current = content.peek();
    if (current?.key !== key) return [];
    try {
      const data = await current.prepare(signal);
      if (signal.aborted) return [];
      shownKey.set(key);
      return [{ key, render: () => current.render(data) }];
    } catch (error) {
      if (signal.aborted) return [];
      const message = errorMessage(error);
      shownKey.set(key);
      return [
        {
          key,
          render: () => (
            <LoadingState
              region
              label="Could not load panel details"
              error={Cell.source<string | null>(message)}
              onRetry={() => bodies.revalidate()}
            />
          ),
        },
      ];
    }
  });

  const showLoading = Cell.derived(
    () => isOpen.get() && animationReady.get() && shownKey.get() === null && bodies.pending.get(),
  );
  const switching = Cell.derived(
    () =>
      shownKey.get() !== null && selectedKey.get() !== null && shownKey.get() !== selectedKey.get(),
  );

  if (container !== undefined) {
    onConnected(container, (node) => {
      containerWidth.set(node.getBoundingClientRect().width);
    });
    useResizeObserver(container, (entries) => {
      const entry = entries[0];
      if (entry !== undefined) containerWidth.set(entry.contentRect.width);
    });
  }

  return {
    element,
    surface,
    selectedTitle,
    isOpen,
    slots,
    bodies,
    showLoading,
    switching,
  };
}

/**
 * Open the panel before preparing its content. Keep the previous body until replacement content
 * is ready or the closing animation finishes.
 */
export function SidePanel(props: SidePanelProps) {
  const { onClose, active } = props;
  const state = useSidePanelState(props);

  const renderBody = () => (
    <>
      {If(state.showLoading, () => (
        <LoadingState region label="Loading details…" />
      ))}
      {For(
        state.bodies,
        (body) => (
          <div inert={state.switching} class={classes.rightPanelBody}>
            {body.render()}
          </div>
        ),
        { key: "key" },
      )}
    </>
  );

  return For(
    state.slots,
    (slot) => {
      if (slot.key === "bottom-sheet") {
        return (
          <ContainerBottomSheet
            open={state.isOpen}
            title={state.selectedTitle}
            active={active}
            onElementChange={(node) => state.element.set(node)}
            onSurfaceChange={(node) => state.surface.set(node)}
            onClose={onClose}
          >
            {renderBody()}
          </ContainerBottomSheet>
        );
      }
      return (
        <RightPanel
          open={state.isOpen}
          title={state.selectedTitle}
          scopedSide={slot.key === "side"}
          onElementChange={(node) => state.element.set(node)}
          onSurfaceChange={(node) => state.surface.set(node)}
          onClose={onClose}
        >
          {renderBody()}
        </RightPanel>
      );
    },
    { key: "key" },
  );
}
