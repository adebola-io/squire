import { Cell, If } from "retend";
import { Icon } from "squire-ui";

import { useAccountView } from "@/scopes/AccountScope";

import classes from "./Sidebar.module.css";

/** Account avatar with icon and loading fallbacks. */
export function AccountAvatar() {
  const view = useAccountView();
  const failed = Cell.source(false);
  const image = Cell.derivedAsync(async (get) => {
    const current = await get(view);
    return current.state === "signedIn" ? (current.image ?? "") : "";
  });
  const showImage = Cell.derivedAsync(async (get) => !get(failed) && (await get(image)) !== "");
  return (
    <span aria-hidden="true" class={classes.avatar}>
      {If(view.pending, {
        true: () => <Icon name="loading" class={classes.avatarLoader} />,
        false: () =>
          If(showImage, {
            true: () => <img src={image} alt="" onError={() => failed.set(true)} />,
            false: () => <Icon name="user" />,
          }),
      })}
    </span>
  );
}
