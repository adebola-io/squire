import { Cell, If } from "retend";
import { Icon } from "squire-ui";

import type { ModelInfo } from "@/platform/desktopClient";

import { InstantSwitch } from "./InstantSwitch";
import { formatTokens, modelName, saveSwitch, type CommonCapabilities } from "./modelStore";
import { useSettings } from "./SettingsScope";

import classes from "./Providers.module.css";

interface ModelRowProps {
  profileId: string;
  /** Initial model data used as a fallback. */
  initial: ModelInfo;
  /** Loaded model pages, including saves and refreshes. */
  rows: Cell<ModelInfo[]>;
  common: Cell<CommonCapabilities>;
  onOpen: (id: string, opener: HTMLElement) => void;
  onSaved: (model: ModelInfo) => void;
}

/** Model summary row with a picker-visibility toggle and a settings-dialog trigger. */
export function ModelRow(props: ModelRowProps) {
  const { profileId, initial, rows, common, onOpen, onSaved } = props;
  const { device, refreshProviders } = useSettings();
  const model = Cell.derived(() => {
    const current = rows.get().find((candidate) => {
      return candidate.id === initial.id;
    });
    return current ?? initial;
  });
  const name = Cell.derived(() => {
    return modelName(model.get());
  });
  const subtitle = Cell.derived(() => {
    const id = model.get().id;
    return name.get() === id ? null : id;
  });
  const shown = Cell.derived(() => {
    return !model.get().prefs.hidden;
  });
  const pickerLabel = Cell.derived(() => {
    return `Show ${name.get()} in the model picker`;
  });
  const settingsTitle = Cell.derived(() => {
    return `Settings for ${name.get()}`;
  });
  // Use the stable model ID as the row key.
  const id = initial.id;

  const open = (event: MouseEvent) => {
    onOpen(model.get().id, event.currentTarget as HTMLElement);
  };
  const savePicker = async (next: boolean) => {
    const saved = await saveSwitch(device.get(), profileId, model.get(), { hidden: !next });
    onSaved(saved);
    refreshProviders();
  };

  return (
    <li data-model-id={id} class={classes.modelItem}>
      <button
        type="button"
        aria-haspopup="dialog"
        title={settingsTitle}
        class={classes.modelRow}
        onClick={open}
      >
        <span class={classes.modelText}>
          <span title={name} class={classes.modelName}>
            {name}
          </span>
          {If(subtitle, (value) => {
            return (
              <span title={value} class={classes.modelId}>
                {value}
              </span>
            );
          })}
        </span>
        <ModelTraits model={model} common={common} />
      </button>
      <InstantSwitch label={pickerLabel} on={shown} save={savePicker} compact />
    </li>
  );
}

interface ModelTraitsProps {
  model: Cell<ModelInfo>;
  common: Cell<CommonCapabilities>;
}

/** Show context size and capabilities that are not shared by every listed model. */
export function ModelTraits(props: ModelTraitsProps) {
  const { model, common } = props;
  const context = Cell.derived(() => {
    return `${formatTokens(model.get().metadata.contextWindow)} context`;
  });
  const tools = Cell.derived(() => {
    return model.get().metadata.tools && !common.get().tools;
  });
  const vision = Cell.derived(() => {
    return model.get().metadata.vision && !common.get().vision;
  });

  return (
    <span class={classes.chips}>
      <span title="Context window, in tokens" class={classes.chip}>
        {context}
      </span>
      {If(tools, () => {
        return (
          <span title="Tool use" class={classes.chip}>
            <Icon name="bolt" aria-hidden="true" />
            Tools
          </span>
        );
      })}
      {If(vision, () => {
        return (
          <span title="Image input" class={classes.chip}>
            <Icon name="eye" aria-hidden="true" />
            Vision
          </span>
        );
      })}
    </span>
  );
}
