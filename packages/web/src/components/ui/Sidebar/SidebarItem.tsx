import { Cell } from "retend";
import type { JSX } from "retend/jsx-runtime";
import { useCurrentRoute } from "retend/router";
import { Icon, type IconName } from "squire-ui";

import { AppLink } from "@/components/ui/AppLink";

import classes from "./Sidebar.module.css";

export interface SidebarItemProps {
  name: string;
  icon: IconName;
  /** Destination path, which may carry a query; also active for descendant routes. */
  path: string;
  exact?: boolean;
  /** Status shown at the end of the row, such as a count. */
  children?: JSX.Children;
}

export function SidebarItem(props: SidebarItemProps) {
  const { name, icon, path, exact = false, children } = props;
  const route = useCurrentRoute();
  // A link's query (Settings' `?device`) says what the page shows, not which page it is.
  const [base] = path.split("?");
  const isCurrent = Cell.derived(() => {
    const current = route.get().path;
    if (base === "/" || exact) {
      return current === base;
    }
    return current === base || current.startsWith(`${base}/`);
  });

  const ariaCurrent = Cell.derived(() => {
    return isCurrent.get() ? "page" : undefined;
  });

  return (
    <AppLink
      href={path}
      data-selected={isCurrent}
      aria-current={ariaCurrent}
      class={classes.sidebarItem}
    >
      <Icon name={icon} aria-hidden="true" class={classes.sidebarItemIcon} />
      <span title={name} class={classes.sidebarItemName}>
        {name}
      </span>
      {children}
    </AppLink>
  );
}
