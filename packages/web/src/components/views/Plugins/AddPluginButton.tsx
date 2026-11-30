import { Menu } from "innate-ui";
import { Cell, Switch } from "retend";
import { Button, Dialog, Icon } from "squire-ui";

import { OptionsMenuContent, OptionsMenuItem } from "@/components/ui/OptionsMenu";
import { usePluginState } from "@/scopes/PluginScope";

import { PluginModal, type PluginModalMode } from "./PluginModal";

import classes from "./Plugins.module.css";

interface AddPluginButtonProps {
  label: string;
  class?: string;
}

export function AddPluginButton(props: AddPluginButtonProps) {
  const { label, class: className } = props;
  const { revalidate } = usePluginState();
  const open = Cell.source(false);
  const mode = Cell.source<PluginModalMode>("package");
  const dialogId = `add-plugin-${crypto.randomUUID()}`;
  const close = () => open.set(false);

  const openFlow = (nextMode: PluginModalMode) => {
    Cell.batch(() => {
      mode.set(nextMode);
      open.set(true);
    });
  };

  return (
    <>
      <div class={classes.addPluginMenu}>
        <Menu align="end">
          <Menu.Trigger>
            <Button type="button" aria-label={label} class={[classes.addPluginTrigger, className]}>
              <span class={classes.addPluginLabel}>{label}</span>
              <Icon name="caret" aria-hidden="true" class={classes.addPluginCaret} />
              <Icon name="plus" aria-hidden="true" class={classes.addPluginPlus} />
            </Button>
          </Menu.Trigger>
          <OptionsMenuContent aria-label={label}>
            <OptionsMenuItem onClick={() => openFlow("mcp")}>
              <Menu.Item.Start>
                <Icon name="mcp" aria-hidden="true" />
              </Menu.Item.Start>
              Add MCP connector
            </OptionsMenuItem>
            <OptionsMenuItem onClick={() => openFlow("package")}>
              <Menu.Item.Start>
                <Icon name="upload" aria-hidden="true" />
              </Menu.Item.Start>
              Import ZIP file
            </OptionsMenuItem>
          </OptionsMenuContent>
        </Menu>
      </div>
      <Dialog id={dialogId} open={open} onOpenChange={(nextOpen) => open.set(nextOpen)}>
        <Dialog.Content size="larger" ariaLabel="Add plugins" class={classes.addPluginDialog}>
          {Switch(mode, {
            package: () => <PluginModal mode="package" onCancel={close} onInstalled={revalidate} />,
            mcp: () => <PluginModal mode="mcp" onCancel={close} onInstalled={revalidate} />,
          })}
        </Dialog.Content>
      </Dialog>
    </>
  );
}
