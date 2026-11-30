import { Button, Dialog, ModalHeading } from "squire-ui";

import { ErrorToast } from "@/components/ui/ErrorToast";

import type { BrowserSettingsModel } from "./useBrowserSettings";

import browserClasses from "./BrowserSettings.module.css";
import deletion from "./DataDeletionSettings.module.css";
import classes from "./SettingsEditor.module.css";

interface ConfirmationProps {
  model: BrowserSettingsModel;
}
export function BrowserConfirmation(props: ConfirmationProps) {
  const { model } = props;
  const handleOpenChange = (next: boolean) => {
    if (!next) {
      model.close();
    }
  };
  return (
    <Dialog id="browser-data-confirmation" open={model.open} onOpenChange={handleOpenChange}>
      <Dialog.Content size="medium" ariaLabel={model.dialogTitle} class={deletion.dialogContent}>
        <div aria-busy={model.busy} class={deletion.dialog}>
          <div class={deletion.intro}>
            <ModalHeading title={model.dialogTitle} subtitle={model.warning} />
          </div>
          <ErrorToast error={model.error} />
          <div class={[deletion.actions, browserClasses.actions]}>
            <Button
              variant="outline"
              disabled={model.busy}
              class={[classes.saveButton, browserClasses.action]}
              onClick={model.close}
            >
              Cancel
            </Button>
            <Button
              variant="danger"
              disabled={model.busy}
              class={[classes.saveButton, browserClasses.action]}
              onClick={model.confirm}
            >
              {model.confirmLabel}
            </Button>
          </div>
        </div>
      </Dialog.Content>
    </Dialog>
  );
}
