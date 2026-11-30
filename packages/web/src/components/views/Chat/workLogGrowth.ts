import { createScope, useScopeContext } from "retend";

/** Rows currently easing their own height. While any are, the log's own motion yields to them. */
export type GrowingRows = Set<object>;

export const WorkLogGrowthScope = createScope<GrowingRows>("WorkLogGrowth");

export function useWorkLogGrowth(): GrowingRows {
  return useScopeContext(WorkLogGrowthScope);
}
