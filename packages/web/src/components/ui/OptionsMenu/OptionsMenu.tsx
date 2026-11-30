import { Menu } from "innate-ui";

import classes from "./OptionsMenu.module.css";

type ContentProps = Parameters<typeof Menu.Content>[0];
type ItemProps = Parameters<typeof Menu.Item>[0];

/*
 * Every menu of options in the app is one of these: Innate's menu, with the account menu's look.
 * Open it with Innate's `Menu` and `Menu.Trigger` as usual, and fill it with the parts in this
 * folder, so a new menu cannot drift from the others.
 */

/** The menu's surface. */
export function OptionsMenuContent(props: ContentProps) {
  const { class: className, ...rest } = props;
  return <Menu.Content {...rest} class={[classes.content, className]} />;
}

/** One choice. `tone="danger"` for one that removes something. */
export function OptionsMenuItem(props: ItemProps) {
  const { class: className, ...rest } = props;
  return <Menu.Item {...rest} class={[classes.item, className]} />;
}
