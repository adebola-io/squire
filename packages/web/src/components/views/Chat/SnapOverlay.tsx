import { Cell, For, onSetup } from "retend";

import type { SnapTarget } from "./chatDrag";

import classes from "./Chat.module.css";

interface SnapOverlayProps {
  target: Cell<SnapTarget | null>;
}

interface SnapGeometry {
  left: string;
  width: string;
}

function geometryFor(target: SnapTarget): SnapGeometry {
  if (target.kind === "open") {
    return {
      left: "var(--snap-inset)",
      width: "calc(100% - var(--snap-inset) * 2)",
    };
  }
  const { slot, total } = target;
  const slotWidth = `((100% - var(--snap-inset) * ${total + 1}) / ${total})`;
  return {
    left: `calc(var(--snap-inset) * ${slot + 1} + ${slotWidth} * ${slot})`,
    width: `calc${slotWidth}`,
  };
}

function useSnapOverlayState(target: Cell<SnapTarget | null>) {
  const lastTarget = Cell.source<SnapTarget>({ kind: "open" });
  const gliding = Cell.source(false);
  let glideFrame: number | undefined;

  const visible = Cell.derived(() => target.get() !== null);
  // Adding to an existing split outlines every slot the new pane could take. The outlines follow
  // the last target, so they keep their layout while they fade out.
  const guideTotal = (current: SnapTarget | null) =>
    current?.kind === "snap" && current.total > 2 ? current.total : 0;
  const guideSlots = Cell.derived(() =>
    Array.from({ length: guideTotal(lastTarget.get()) }, (_, index) => ({ key: index })),
  );
  const showGuides = Cell.derived(() => guideTotal(target.get()) > 0);
  const guideCount = Cell.derived(() => String(Math.max(1, guideSlots.get().length)));
  const activeGeometry = Cell.derived(() => geometryFor(lastTarget.get()));
  const highlightLeft = Cell.derived(() => activeGeometry.get().left);
  const highlightWidth = Cell.derived(() => activeGeometry.get().width);

  const cancelFrame = () => {
    if (glideFrame !== undefined) {
      cancelAnimationFrame(glideFrame);
      glideFrame = undefined;
    }
  };

  target.listen((next) => {
    if (next !== null) {
      const wasVisible = gliding.peek();
      lastTarget.set(next);
      if (!wasVisible) {
        cancelFrame();
        // Position the highlight at the entry slot before enabling position glide so it blooms in
        // place on entry, then glides smoothly when moving between slots.
        glideFrame = requestAnimationFrame(() => {
          glideFrame = undefined;
          if (target.peek() !== null) gliding.set(true);
        });
      }
      return;
    }
    cancelFrame();
    gliding.set(false);
  });

  onSetup(() => cancelFrame);

  return {
    visible,
    gliding,
    guideSlots,
    showGuides,
    guideCount,
    highlightLeft,
    highlightWidth,
  };
}

/**
 * Pure translucent Windows-style snap highlight rendered over the chat stage while dragging a
 * sidebar conversation out over the workspace. Intentionally contains no text labels.
 */
export function SnapOverlay(props: SnapOverlayProps) {
  const { target } = props;
  const state = useSnapOverlayState(target);

  return (
    <div aria-hidden="true" data-visible={state.visible} class={classes.snapLayer}>
      <div
        data-visible={state.showGuides}
        class={classes.snapGuides}
        style={{ "--snap-total": state.guideCount }}
      >
        {For(
          state.guideSlots,
          () => (
            <div class={classes.snapGuideSlot} />
          ),
          { key: "key" },
        )}
      </div>
      <div
        data-visible={state.visible}
        data-glide={state.gliding}
        class={classes.snapHighlight}
        style={{
          "--snap-left": state.highlightLeft,
          "--snap-width": state.highlightWidth,
        }}
      />
    </div>
  );
}
