import { Sheet } from "innate-ui";
import type { Cell } from "retend";
import type { JSX } from "retend/jsx-runtime";

import classes from "./MobileSheet.module.css";

interface MobileSheetProps {
  id: string;
  label: JSX.ValueOrCell<string>;
  open: Cell<boolean>;
  onOpenChange: (open: boolean) => void;
  children: JSX.Children;
}

/** The phone-sized replacement for a menu: a bottom sheet of actions. */
export function MobileSheet(props: MobileSheetProps) {
  const { id, label, open, onOpenChange, children } = props;
  return (
    <Sheet id={id} side="bottom" open={open} onOpenChange={onOpenChange}>
      <Sheet.Content aria-label={label} class={classes.sheet}>
        <Sheet.Handle />
        {children}
      </Sheet.Content>
    </Sheet>
  );
}

interface SheetActionProps {
  /** Leading icon. */
  start: JSX.Template;
  /** Trailing mark, such as a checkmark or a chevron. */
  end?: JSX.Template;
  children: JSX.Children;
  /** Accessible name when the visible label leaves out what the icons show. */
  label?: string;
  tone?: "danger";
  disabled?: JSX.ValueOrCell<boolean>;
  onClick: () => void;
}

/** One full-width, touch-sized row in a mobile sheet. */
export function SheetAction(props: SheetActionProps) {
  const { start, end, children, label, tone, disabled, onClick } = props;
  return (
    <button
      type="button"
      aria-label={label}
      data-tone={tone}
      disabled={disabled}
      class={classes.action}
      onClick={onClick}
    >
      {start}
      <span class={classes.label}>{children}</span>
      {end}
    </button>
  );
}
