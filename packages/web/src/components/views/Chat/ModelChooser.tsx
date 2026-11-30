import { Popover } from "innate-ui";
import { Await, Cell, If } from "retend";
import { Icon, Skeleton } from "squire-ui";

import type { ModelRef } from "@/platform/desktopEvents";
import { useChat } from "@/scopes/ChatScope";

import { effortLabel, useSelectedEffort } from "./effort";
import { useModelMark, useModelName } from "./modelDisplay";
import { ModelPicker } from "./ModelPicker";
import { useChatModelSource, type ModelSource } from "./modelSource";

import classes from "./Chat.module.css";

interface ModelChooserProps {
  /** A model chosen outside a conversation, such as a routine's. Omit for the composer, which
   * also chooses the reasoning effort. */
  source?: ModelSource;
  side?: "top" | "bottom";
  id?: string;
  class?: string;
}

export function ModelChooser(props: ModelChooserProps) {
  const { source, side = "top", id, class: className } = props;
  const open = Cell.source(false);
  const effortMenuOpen = Cell.source(false);
  const chat = source === undefined ? useChat() : null;
  const effort = chat === null ? null : useComposerEffort();
  const { selectedModel } = source ?? useChatModelSource();
  const modelMark = useModelMark((get) => get(selectedModel), "brain", source);
  const modelLabel = useModelName((get) => get(selectedModel), "Choose model", source);
  const handlePointerDownOutside = (event: PointerEvent) => {
    // Keep the picker open while its portalled effort menu handles the click.
    if (effortMenuOpen.get()) {
      event.preventDefault();
    }
  };
  chat?.modelIntent.listen((model) => {
    if (model?.modelId) open.set(false);
  });
  const pickerSource: ModelSource | undefined = source && {
    ...source,
    selectModel: (model: ModelRef) => {
      source.selectModel(model);
      open.set(false);
    },
  };
  const pickerEffort =
    chat === null
      ? undefined
      : { open: effortMenuOpen, onOpenChange: (next: boolean) => effortMenuOpen.set(next) };
  return (
    <div class={[classes.modelOptions, className]}>
      {/* The mark, the name and the effort are read separately; wait for all three so the trigger
       * is drawn once, at its full size, instead of growing as each arrives. */}
      <Await
        fallback={
          <div aria-hidden="true" class={classes.modelTrigger}>
            <Skeleton class={classes.modelTriggerSkeleton} />
          </div>
        }
      >
        <Popover open={open} side={side} align="end" onOpenChange={(next) => open.set(next)}>
          <Popover.Trigger>
            <button
              id={id}
              type="button"
              title={modelLabel}
              aria-label="Choose model"
              class={classes.modelTrigger}
            >
              <Icon name={modelMark} aria-hidden="true" />
              <span class={classes.modelLabel}>
                <span class={classes.modelName}>{modelLabel}</span>
                {If(effort, (level) => (
                  <span class={classes.modelEffort}>{level}</span>
                ))}
              </span>
            </button>
          </Popover.Trigger>
          <Popover.Content
            aria-label="Choose model"
            autoFocus={false}
            showArrow={false}
            class={classes.modelPickerPopover}
            onPointerDownOutside={handlePointerDownOutside}
          >
            <ModelPicker
              source={pickerSource}
              effort={pickerEffort}
              onSelect={() => open.set(false)}
            />
          </Popover.Content>
        </Popover>
      </Await>
    </div>
  );
}

/** The composer's reasoning effort label, empty when the model has none. */
function useComposerEffort() {
  const selectedEffort = useSelectedEffort();
  return Cell.derivedAsync(async (get) => {
    const selected = await get(selectedEffort);
    return selected ? effortLabel(selected.effort) : "";
  });
}
