import { Menu } from "innate-ui";

import classes from "./OptionsMenu.module.css";

type LabelProps = Parameters<typeof Menu.Label>[0];

/** A quiet heading over a group of choices. */
export function OptionsMenuLabel(props: LabelProps) {
  const { class: className, ...rest } = props;
  return <Menu.Label {...rest} class={[classes.label, className]} />;
}

/** Between groups of choices. */
export function OptionsMenuSeparator() {
  return <Menu.Separator class={classes.separator} />;
}
