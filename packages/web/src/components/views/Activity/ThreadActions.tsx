import { Menu } from "innate-ui";
import { Cell, type AsyncCell } from "retend";
import { Icon } from "squire-ui";

import { OptionsMenuContent, OptionsMenuItem } from "@/components/ui/OptionsMenu";

import classes from "./Activity.module.css";

interface ThreadActionsProps {
  title: AsyncCell<string>;
  onDelete: () => void;
}

/** Show secondary actions on hover or keyboard focus. */
export function ThreadActions(props: ThreadActionsProps) {
  const { title, onDelete } = props;
  const open = Cell.source(false);
  const label = Cell.derivedAsync(async (get) => `Actions for ${await get(title)}`);
  const handleDelete = () => {
    open.set(false);
    onDelete();
  };
  return (
    <Menu open={open} side="bottom" align="end" onOpenChange={(next) => open.set(next)}>
      <Menu.Trigger>
        <button type="button" title={label} aria-label={label} class={classes.threadActionsTrigger}>
          <Icon name="threeDots" aria-hidden="true" />
        </button>
      </Menu.Trigger>
      <OptionsMenuContent aria-label={label}>
        <OptionsMenuItem tone="danger" onClick={handleDelete}>
          <Menu.Item.Start>
            <Icon name="trash" aria-hidden="true" />
          </Menu.Item.Start>
          Delete thread
        </OptionsMenuItem>
      </OptionsMenuContent>
    </Menu>
  );
}
