import type { JSX } from "retend/jsx-runtime";

import classes from "./Skeleton.module.css";

interface SkeletonProps {
  /** Sizes the block from a class, for the places that share a shape. */
  class?: JSX.ValueOrCell<string | undefined>;
  /** A CSS length. Omit to fill the container. */
  width?: string;
  /** A CSS length. Omit for one line of the surrounding text. */
  height?: string;
}

/**
 * A block that holds a place while its content loads, so the things beside it do not move when it
 * arrives. Give it the size of what it stands in for: a name bar, a mark, a whole row.
 */
export function Skeleton(props: SkeletonProps) {
  const { class: classProp, width, height } = props;
  const style: Record<string, string> = {};
  if (width !== undefined) style.width = width;
  if (height !== undefined) style.height = height;

  return <span class={[classes.skeleton, classProp]} style={style} aria-hidden="true" />;
}

export type { SkeletonProps };
