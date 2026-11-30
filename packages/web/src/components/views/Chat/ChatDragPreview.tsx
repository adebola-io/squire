import { Cell, If } from "retend";
import { Teleport } from "retend-web";
import { Icon, type IconName } from "squire-ui";

import { useLayout } from "@/scopes/LayoutScope";

import type { ChatDragController } from "./chatDrag";

import classes from "./Chat.module.css";

interface ChatDragPreviewProps {
  drag: ChatDragController;
}

/** Floating copy of a dragged chat or split row that tracks the pointer and returns to its slot. */
export function ChatDragPreview(props: ChatDragPreviewProps) {
  const { drag } = props;
  const { sidebarIsModal } = useLayout();
  const hasPreview = Cell.derived(() => drag.floating.get() !== null);
  const isSplit = Cell.derived(() => drag.floating.get()?.kind === "split");
  const splitIcon = Cell.derived<IconName>(() =>
    (drag.floating.get()?.paneCount ?? 2) >= 3 ? "splitThree" : "splitTwo",
  );
  const title = Cell.derived(() => drag.floating.get()?.title ?? "");
  const preview = Cell.derived(() => drag.floating.get()?.preview ?? "");
  const selected = Cell.derived(() => drag.floating.get()?.selected ?? false);
  const returning = Cell.derived(() => drag.floating.get()?.returning ?? false);
  const width = Cell.derived(() => {
    const current = drag.floating.get();
    return current === null ? undefined : `${current.width}px`;
  });
  const transform = Cell.derived(() => {
    const current = drag.floating.get();
    return current === null ? undefined : `translate3d(${current.x}px, ${current.y}px, 0)`;
  });
  const portalTarget = () => (sidebarIsModal.peek() ? "#squire-navigation" : "body");
  const handleTransitionEnd = (event: TransitionEvent) => {
    if (event.propertyName === "transform" && drag.floating.peek()?.returning) {
      drag.finishReturn();
    }
  };

  return If(hasPreview, () => (
    <Teleport to={portalTarget()}>
      <div
        data-selected={selected}
        data-returning={returning}
        aria-hidden="true"
        class={[classes.historyButton, classes.dragPreview]}
        onTransitionEnd={handleTransitionEnd}
        style={{ width, transform }}
      >
        <span class={classes.historyTitle}>
          {If(isSplit, () => (
            <Icon name={splitIcon} aria-hidden="true" class={classes.splitRowIcon} />
          ))}
          <span class={classes.historyTitleText}>{title}</span>
        </span>
        <span class={classes.historyPreview}>{preview}</span>
      </div>
    </Teleport>
  ));
}
