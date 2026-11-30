import { Menu } from "innate-ui";

import classes from "./OptionsMenu.module.css";

type SubTriggerProps = Parameters<typeof Menu.SubTrigger>[0];
type RadioItemProps = Parameters<typeof Menu.RadioItem>[0];

/** A choice that opens a submenu: wrap it and its `OptionsMenuContent` in `Menu.Sub`. */
export function OptionsMenuSubTrigger(props: SubTriggerProps) {
  const { class: className, ...rest } = props;
  return <Menu.SubTrigger {...rest} class={[classes.item, className]} />;
}

/** One of a set of exclusive choices, inside `Menu.RadioGroup`. */
export function OptionsMenuRadioItem(props: RadioItemProps) {
  const { class: className, ...rest } = props;
  return <Menu.RadioItem {...rest} class={[classes.item, className]} />;
}
