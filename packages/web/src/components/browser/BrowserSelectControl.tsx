import { Cell, For, If, onSetup, type SourceCell } from "retend";
import { Icon } from "squire-ui";

import type { BrowserControl, BrowserSelectOption } from "@/platform/browserViewer";

import classes from "./Browser.module.css";

export interface SelectControlProps {
  control: BrowserControl;
  style: Record<string, string>;
  onSelect: (index: number) => void;
  onDismiss: () => void;
}

interface SelectRow {
  key: string;
  groupLabel?: string;
  option?: BrowserSelectOption;
}

interface SelectRowProps {
  row: SelectRow;
  selectedIndex: number;
  highlighted: Cell<number>;
  onOptionElement: (index: number, element: HTMLElement | null) => void;
  onHighlight: (index: number) => void;
  onSelect: (index: number) => void;
}

function buildSelectRows(options: BrowserSelectOption[]): SelectRow[] {
  const rows: SelectRow[] = [];
  let lastGroup: string | undefined;
  let groupSeq = 0;
  for (const option of options) {
    if (option.group && option.group !== lastGroup) {
      groupSeq += 1;
      rows.push({ key: `g-${groupSeq}`, groupLabel: option.group });
      lastGroup = option.group;
    } else if (!option.group) {
      lastGroup = undefined;
    }
    rows.push({ key: `o-${option.index}`, option });
  }
  return rows;
}

function findInitialIndex(control: BrowserControl, options: BrowserSelectOption[]): number {
  if (
    typeof control.selectedIndex === "number" &&
    control.selectedIndex >= 0 &&
    control.selectedIndex < options.length &&
    !options[control.selectedIndex].disabled
  ) {
    return control.selectedIndex;
  }
  return options.findIndex((o) => !o.disabled);
}

function scrollOptionIntoView(optionElements: Map<number, HTMLElement>, index: number) {
  optionElements.get(index)?.scrollIntoView({
    block: "nearest",
  });
}

function createSelectKeyHandler(
  options: BrowserSelectOption[],
  highlighted: SourceCell<number>,
  optionElements: Map<number, HTMLElement>,
  onSelect: (index: number) => void,
  onDismiss: () => void,
) {
  let typeahead = "";
  let timer: ReturnType<typeof setTimeout> | undefined;

  const focusOption = (idx: number) => {
    highlighted.set(idx);
    scrollOptionIntoView(optionElements, idx);
  };

  const move = (delta: 1 | -1) => {
    if (options.length === 0) return;
    const current = highlighted.get();
    let idx = current < 0 ? (delta > 0 ? -1 : 0) : current;
    for (let step = 0; step < options.length; step++) {
      idx = (idx + delta + options.length) % options.length;
      if (!options[idx].disabled) {
        focusOption(idx);
        return;
      }
    }
  };

  const jumpEdge = (first: boolean) => {
    const target = (first ? options : [...options].reverse()).find((o) => !o.disabled);
    if (target) focusOption(target.index);
  };

  const navActions: Record<string, () => void> = {
    Escape: onDismiss,
    ArrowDown: () => move(1),
    ArrowUp: () => move(-1),
    Home: () => jumpEdge(true),
    End: () => jumpEdge(false),
  };

  const onKeyDown = (event: KeyboardEvent) => {
    event.stopPropagation();
    const action = navActions[event.key];
    if (action) {
      event.preventDefault();
      action();
      return;
    }
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      const opt = options[highlighted.get()];
      if (opt && !opt.disabled) onSelect(opt.index);
      return;
    }
    if (event.key.length === 1 && !event.ctrlKey && !event.metaKey && !event.altKey) {
      event.preventDefault();
      typeahead += event.key.toLowerCase();
      clearTimeout(timer);
      timer = setTimeout(() => {
        typeahead = "";
      }, 600);
      const match = options.find(
        (o) => !o.disabled && (o.label || o.value).toLowerCase().startsWith(typeahead),
      );
      if (match) focusOption(match.index);
    }
  };

  return {
    onKeyDown,
    dispose: () => clearTimeout(timer),
  };
}

function SelectRowItem(props: SelectRowProps) {
  const { row, selectedIndex, highlighted, onOptionElement, onHighlight, onSelect } = props;
  const optionRef = Cell.source<HTMLButtonElement | null>(null);
  const opt = row.option;
  const optionIndex = opt?.index ?? -1;
  const isSelected = optionIndex >= 0 && optionIndex === selectedIndex;
  const selectedAttr = isSelected ? "true" : undefined;
  const labelText = opt ? opt.label || opt.value : "";
  const isHighlighted = Cell.derived(() => optionIndex >= 0 && highlighted.get() === optionIndex);

  if (row.groupLabel !== undefined || !opt) {
    return <div class={classes.controlGroupLabel}>{row.groupLabel}</div>;
  }

  const handlePointerEnter = () => {
    if (!opt.disabled) onHighlight(opt.index);
  };
  const handleClick = () => {
    if (!opt.disabled) onSelect(opt.index);
  };

  optionRef.listen((element) => onOptionElement(opt.index, element));
  onSetup(() => () => onOptionElement(opt.index, null));

  return (
    <button
      ref={optionRef}
      type="button"
      role="option"
      disabled={opt.disabled}
      aria-selected={isSelected}
      data-selected={selectedAttr}
      data-highlighted={isHighlighted}
      class={classes.controlOption}
      onPointerEnter={handlePointerEnter}
      onClick={handleClick}
    >
      <span aria-hidden="true" class={classes.controlOptionCheck}>
        {If(isSelected, () => (
          <Icon name="checkmark" />
        ))}
      </span>
      <span class={classes.controlOptionLabel}>{labelText}</span>
    </button>
  );
}

export function BrowserSelectControl(props: SelectControlProps) {
  const { control, style, onSelect, onDismiss } = props;
  const options = control.options ?? [];
  const rows = Cell.source(buildSelectRows(options));
  const isEmpty = options.length === 0;
  const hasRows = !isEmpty;
  const selectedIndex = control.selectedIndex ?? -1;
  const initialIndex = findInitialIndex(control, options);
  const highlighted = Cell.source(initialIndex);
  const listRef = Cell.source<HTMLDivElement | null>(null);
  const optionElements = new Map<number, HTMLElement>();
  const registerOption = (index: number, element: HTMLElement | null) => {
    if (element === null) optionElements.delete(index);
    else optionElements.set(index, element);
  };
  const keyNav = createSelectKeyHandler(options, highlighted, optionElements, onSelect, onDismiss);

  const handleBackdropDown = (event: PointerEvent) => {
    event.preventDefault();
    event.stopPropagation();
    onDismiss();
  };
  const stopEvent = (event: Event) => {
    event.stopPropagation();
  };

  onSetup(() => {
    queueMicrotask(() => {
      const el = listRef.get();
      if (!el) return;
      el.focus({ preventScroll: true });
      if (initialIndex >= 0) scrollOptionIntoView(optionElements, initialIndex);
    });
    return () => keyNav.dispose();
  });

  return (
    <div
      class={classes.controlBackdrop}
      onPointerDown={handleBackdropDown}
      onTouchStart={stopEvent}
      onTouchMove={stopEvent}
    >
      <div
        ref={listRef}
        role="listbox"
        tabIndex={0}
        aria-label="Select option"
        class={classes.controlSelect}
        onPointerDown={stopEvent}
        onClick={stopEvent}
        onWheel={stopEvent}
        onTouchStart={stopEvent}
        onTouchMove={stopEvent}
        onKeyDown={keyNav.onKeyDown}
        style={style}
      >
        {If(isEmpty, () => (
          <div class={classes.controlEmpty}>No options</div>
        ))}
        {If(hasRows, () =>
          For(
            rows,
            (row) => (
              <SelectRowItem
                row={row}
                selectedIndex={selectedIndex}
                highlighted={highlighted}
                onOptionElement={registerOption}
                onHighlight={(index) => highlighted.set(index)}
                onSelect={onSelect}
              />
            ),
            { key: (row) => row.key },
          ),
        )}
      </div>
    </div>
  );
}
