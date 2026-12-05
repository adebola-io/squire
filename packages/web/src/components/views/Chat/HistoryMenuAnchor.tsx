import { Cell, If } from "retend";

import classes from "./Chat.module.css";

/** Where a history row's actions menu opens: under the row (keyboard), or at the pointer. */
export type MenuAnchor = { kind: "row" } | { kind: "point"; x: number; y: number };

type PointStyle = { left: string; top: string };

/**
 * Anchor state for a history row's actions menu. CSS anchors the menu to
 * `--history-actions-anchor`: the row while `isRowAnchor`, otherwise a zero-size point
 * (`MenuPointAnchor`) at the pointer.
 */
export function useMenuAnchor() {
  const anchor = Cell.source<MenuAnchor | null>(null);
  const isRowAnchor = Cell.derived(() => anchor.get()?.kind === "row");
  const pointAnchor = Cell.derived((): PointStyle | null => {
    const current = anchor.get();
    return current?.kind === "point" ? { left: `${current.x}px`, top: `${current.y}px` } : null;
  });
  return { anchor, isRowAnchor, pointAnchor };
}

interface MenuPointAnchorProps {
  point: Cell<PointStyle | null>;
}

/** The zero-size fixed anchor a right-click or long-press menu opens from. */
export function MenuPointAnchor(props: MenuPointAnchorProps) {
  const { point } = props;
  return If(point, (style) => (
    <span aria-hidden="true" class={classes.historyMenuPointAnchor} style={style} />
  ));
}
