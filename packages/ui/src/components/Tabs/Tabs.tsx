import { Cell, For, type SourceCell } from "retend";
import { useResizeObserver } from "retend-utils/hooks";
import type { JSX } from "retend/jsx-runtime";

import classes from "./Tabs.module.css";

export interface TabOption<T extends string> {
  value: T;
  label: string;
}

interface TabsProps<T extends string> {
  value: Cell<T>;
  onChange: (value: T) => void;
  tabs: TabOption<T>[];
  label: string;
  class?: JSX.ValueOrCellOrPromise<string | undefined>;
}

interface Selection {
  start: number;
  size: number;
}

export function Tabs<T extends string>(props: TabsProps<T>) {
  const { value, onChange, tabs, label, class: className } = props;
  const listRef = Cell.source<HTMLDivElement | null>(null);
  const tabRefs = new Map<string, SourceCell<HTMLButtonElement | null>>();
  for (const tab of tabs) {
    tabRefs.set(tab.value, Cell.source<HTMLButtonElement | null>(null));
  }
  const selection = Cell.source<Selection | null>(null);
  const measure = () => {
    const list = listRef.get();
    const button = tabRefs.get(value.get())?.get() ?? null;
    if (list === null || button === null) {
      return;
    }
    const listBox = list.getBoundingClientRect();
    const tabBox = button.getBoundingClientRect();
    selection.set({ start: tabBox.left - listBox.left, size: tabBox.width });
  };
  value.listen(measure);
  useResizeObserver([listRef, ...tabRefs.values()], measure);

  const ready = Cell.derived(() => selection.get() !== null);
  const geometry = {
    "--tab-rule-start": Cell.derived(() => `${selection.get()?.start ?? 0}px`),
    "--tab-rule-size": Cell.derived(() => `${selection.get()?.size ?? 0}px`),
  };

  return (
    <div ref={listRef} class={[classes.tabs, className]} role="tablist" aria-label={label}>
      {For(tabs, (tab) => {
        const selected = Cell.derived(() => value.get() === tab.value);
        return (
          <button
            ref={tabRefs.get(tab.value)}
            class={classes.tab}
            type="button"
            role="tab"
            aria-selected={selected}
            onClick={() => {
              onChange(tab.value);
            }}
          >
            {tab.label}
          </button>
        );
      })}
      <span class={classes.rule} style={geometry} data-ready={ready} aria-hidden="true" />
    </div>
  );
}
