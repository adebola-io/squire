import { Cell, type AsyncCell } from "retend";

/**
 * Mirror the latest resolved async value into a synchronous cell, retaining the previous
 * value while a new task runs so downstream UI can use ordinary Cell.derived cells.
 *
 * The value is read whenever the cell stops being pending, rather than from `listen`: a task
 * whose first run was superseded never announces its first settled value through `listen`, and
 * later runs that settle on the same value announce nothing either, so the mirror would stay
 * empty. `pending` turns false exactly when the latest run settles. A failed run keeps the
 * previous value.
 */
export function useDerivedSync<T>(source: AsyncCell<T>): Cell<T | null> {
  const value = Cell.source<T | null>(null);
  source.pending.listen(async (busy) => {
    if (busy || source.error.peek() !== null) return;
    value.set(await source.peek());
  });
  return value;
}
