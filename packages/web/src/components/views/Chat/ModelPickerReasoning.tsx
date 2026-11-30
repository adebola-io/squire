import { Menu } from "innate-ui";
import { Cell, For, If } from "retend";
import { Icon } from "squire-ui";

import { ErrorToast } from "@/components/ui/ErrorToast";
import {
  OptionsMenuContent,
  OptionsMenuLabel,
  OptionsMenuRadioItem,
} from "@/components/ui/OptionsMenu";
import { saveModelPrefs } from "@/platform/desktopClient";
import { useChat } from "@/scopes/ChatScope";

import {
  EFFORT_LABELS as LABELS,
  effortLabel,
  useSelectedEffort,
  withEffort,
  type Effort,
} from "./effort";

import classes from "./Chat.module.css";

interface ModelPickerReasoningProps {
  onSelect?: () => void;
  open: Cell<boolean>;
  onOpenChange: (open: boolean) => void;
}

/** Reasoning-effort menu in the model-picker footer. */
export function ModelPickerReasoning(props: ModelPickerReasoningProps) {
  const { onSelect, open, onOpenChange } = props;
  const { activeDevice, selectedModel, modelDiscovery, nativeOptions, busy, snapshot } = useChat();
  const selected = useSelectedEffort();

  const save = Cell.task(async (next: Effort) => {
    const device = activeDevice.get();
    const current = await selected.get();
    if (current === null || activeDevice.get() !== device) return;
    const options = withEffort(nativeOptions.get() ?? current.info.prefs.nativeOptions, next);
    await saveModelPrefs(device, current.model, {
      ...current.info.prefs,
      nativeOptions: options,
    });
    const active = await selectedModel.get();
    // A selection change while saving must not transfer options to another computer.
    if (activeDevice.get() !== device) {
      modelDiscovery.invalidate();
      return;
    }
    if (active?.profileId === current.model.profileId && active.modelId === current.model.modelId) {
      nativeOptions.set(options);
    }
    modelDiscovery.refresh(current.model.profileId);
  });
  const blocked = Cell.derived(() => {
    return (
      save.pending.get() || busy.get() || snapshot.get()?.conversation.executionStatus === "running"
    );
  });
  // Close the picker only once the preference is saved, so a failure stays visible below.
  const commit = async (next: Effort) => {
    if (blocked.get()) return;
    await save.runWith(next);
    if (save.error.get() === null) onSelect?.();
  };
  const handleEffortChange = (effort: Effort) => {
    void commit(effort);
    onOpenChange(false);
  };

  return If(selected, (current) => (
    <>
      <Menu open={open} side="left" align="end" onOpenChange={onOpenChange}>
        <Menu.Trigger>
          <button
            type="button"
            disabled={blocked}
            aria-busy={save.pending}
            class={classes.modelPickerReasoningTrigger}
          >
            <Icon name="brain" aria-hidden="true" />
            <span>Effort</span>
            <span aria-live="polite" class={classes.modelPickerReasoningValue}>
              {If(save.pending, {
                true: () => "Saving…",
                false: () => effortLabel(current.effort),
              })}
            </span>
            {If(save.pending, {
              true: () => (
                <Icon
                  name="loading"
                  aria-hidden="true"
                  class={classes.modelPickerReasoningSpinner}
                />
              ),
              false: () => (
                <Icon name="caret" aria-hidden="true" class={classes.modelPickerReasoningCaret} />
              ),
            })}
          </button>
        </Menu.Trigger>
        <OptionsMenuContent aria-label="Reasoning effort" class={classes.modelPickerReasoningMenu}>
          <OptionsMenuLabel class={classes.reasoningHint}>
            More effort may help, but takes longer.
          </OptionsMenuLabel>
          <Menu.RadioGroup<Effort> value={current.effort} onChange={handleEffortChange}>
            {For(current.supported, (level) => (
              <OptionsMenuRadioItem value={level} disabled={blocked}>
                {LABELS[level]}
              </OptionsMenuRadioItem>
            ))}
          </Menu.RadioGroup>
        </OptionsMenuContent>
      </Menu>
      <ErrorToast error={save.error} />
    </>
  ));
}
