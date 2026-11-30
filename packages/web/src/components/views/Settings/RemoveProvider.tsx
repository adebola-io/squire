import { Cell, If } from "retend";
import type { AsyncCell } from "retend";
import { useRouter } from "retend/router";
import { Icon } from "squire-ui";

import { ConfirmDeleteDialog } from "@/components/ui/ConfirmDeleteDialog/ConfirmDeleteDialog";
import { deleteProvider } from "@/platform/desktopClient";
import type { DesktopProviderProfile } from "@/platform/desktopClient";

import { settingsPath } from "./settingsDevice";
import { useSettings } from "./SettingsScope";

import classes from "./Providers.module.css";

interface RemoveProviderProps {
  profile: DesktopProviderProfile;
  name: AsyncCell<string>;
}

/**
 * Confirm removal before deleting a provider and its key. Built-in providers remain listed;
 * removal clears only their credentials.
 */
export function RemoveProvider(props: RemoveProviderProps) {
  const { profile, name } = props;
  const { device, refreshProviders } = useSettings();
  const router = useRouter();
  const open = Cell.source(false);
  const remove = Cell.task(async () => {
    await deleteProvider(device.get(), profile.id);
    open.set(false);
    refreshProviders();
    if (!profile.builtin) {
      await router.navigate(settingsPath("/settings/providers", device.get()));
    }
  });
  const dialogId = `remove-provider-${crypto.randomUUID()}`;
  // A built-in provider stays in the list; only its saved key goes.
  const removesKey = profile.builtin;
  const triggerLabel = removesKey ? "Remove key" : "Remove provider";
  const title = removesKey
    ? `Remove ${profile.displayName} key?`
    : If(name, (value) => <>Remove {value}?</>);
  const message = removesKey
    ? "Its saved API key is deleted from this device. The provider stays in the list."
    : "Its connection and saved API key are deleted from this device. Chats that used it stay in your history.";
  const confirmLabel = removesKey ? "Remove key" : "Remove";
  const handleOpenChange = (next: boolean) => open.set(next);
  const handleCancel = () => {
    if (!remove.pending.get()) open.set(false);
  };
  const handleConfirm = () => {
    if (!remove.pending.get()) void remove.runWith(null);
  };

  return (
    <ConfirmDeleteDialog
      id={dialogId}
      open={open}
      trigger={
        // Apply the destructive color to both the icon and label.
        <button type="button" title={triggerLabel} class={classes.dangerTextButton}>
          <Icon name="trash" aria-hidden="true" />
          {triggerLabel}
        </button>
      }
      title={title}
      message={message}
      confirmLabel={confirmLabel}
      busy={remove.pending}
      error={remove.error}
      onOpenChange={handleOpenChange}
      onCancel={handleCancel}
      onConfirm={handleConfirm}
    />
  );
}
