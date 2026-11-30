import { If } from "retend";
import type { JSX } from "retend/jsx-runtime";

import classes from "./OptionsMenu.module.css";

interface OptionsMenuTextProps {
  /** The choice itself. */
  name: JSX.ValueOrCell<string>;
  /** A second, quieter line under it, such as a computer's state. */
  detail?: JSX.ValueOrCell<string>;
}

/** An item's text when it has a second line. */
export function OptionsMenuText(props: OptionsMenuTextProps) {
  const { name, detail } = props;
  return (
    <span class={classes.text}>
      <span class={classes.name}>{name}</span>
      {If(detail, (line) => (
        <span class={classes.detail}>{line}</span>
      ))}
    </span>
  );
}

/**
 * The same look for the one menu that cannot be Innate's: the chat row's context menu, which has to
 * open inside the sidebar when the sidebar is a modal dialog. `surface` is the menu, `item` each
 * choice.
 */
export const optionsMenuClasses = {
  surface: classes.surface,
  item: classes.item,
};
