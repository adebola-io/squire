import { Await, Cell, For, If } from "retend";

import { LoadingState } from "@/components/ui/LoadingState";
import {
  DesktopRequestError,
  getDesktopPersonalization,
  updateDesktopPersonalization,
  type DesktopPersonalization,
} from "@/platform/desktopClient";
import type { DeviceId } from "@/platform/deviceScope";
import { errorMessage } from "@/utils/misc";

import { useSettings } from "../SettingsScope";
import { InstructionField, PresetOptions, instructionsError } from "./PersonalizationFields";
import { PersonalizationFooter } from "./PersonalizationFooter";

import editor from "../SettingsEditor.module.css";

interface PersonalizationFormProps {
  initial: DesktopPersonalization;
  device: DeviceId;
}

function PersonalizationForm(props: PersonalizationFormProps) {
  const { initial, device } = props;
  const saved = Cell.source(initial);
  const draft = Cell.source(initial);
  const errors = Cell.source<Record<string, string>>({});
  const success = Cell.source(false);
  const update = Cell.task(async (value: DesktopPersonalization) => {
    const result = await updateDesktopPersonalization(device, value);
    Cell.batch(() => {
      saved.set(result);
      draft.set(result);
      errors.set({});
      success.set(true);
    });
  });
  const busy = update.pending;
  const dirty = Cell.derived(
    () =>
      draft.get().preset !== saved.get().preset ||
      draft.get().instructions !== saved.get().instructions,
  );
  const validation = Cell.derived(() => errors.get().instructions ?? null);
  const message = Cell.derived(() => {
    const cause = update.error.get();
    return cause === null ? null : errorMessage(cause);
  });
  const change = (patch: Partial<DesktopPersonalization>) => {
    const next = { ...draft.get(), ...patch };
    Cell.batch(() => {
      draft.set(next);
      success.set(false);
      if (errors.get().instructions && !instructionsError(next.instructions)) {
        errors.set({});
      }
    });
  };
  const validate = () => {
    const reason = instructionsError(draft.get().instructions);
    errors.set(reason ? { instructions: reason } : {});
    return reason === null;
  };
  const save = async (event: SubmitEvent | undefined) => {
    if (!event || busy.get() || !dirty.get() || !validate()) return;
    await update.runWith({ ...draft.get() });
    const cause = update.error.peek();
    if (cause instanceof DesktopRequestError && cause.fields) {
      errors.set(cause.fields);
    }
  };

  return (
    <form aria-busy={busy} class={editor.form} onSubmit--prevent={save}>
      <InstructionField
        draft={draft}
        busy={busy}
        error={validation}
        change={change}
        validate={validate}
      />
      <PresetOptions draft={draft} busy={busy} change={change} />
      <PersonalizationFooter busy={busy} dirty={dirty} error={message} success={success} />
    </form>
  );
}

interface LoadedPersonalization {
  device: DeviceId;
  initial: DesktopPersonalization;
}

/** Edits preferences on the chosen computer, with a fresh form per device. */
export function Personalization() {
  const { device, failure } = useSettings();
  const settings = Cell.derivedAsync(async (get, signal): Promise<LoadedPersonalization[]> => {
    const target = get(device);
    const initial = await getDesktopPersonalization(target, signal);
    return [{ device: target, initial }];
  });
  const loadError = Cell.derived(() => {
    const cause = settings.error.get();
    return cause === null ? null : failure(cause);
  });
  const retry = () => settings.revalidate();
  const unavailable = () => (
    <LoadingState region label="Loading personalization…" error={loadError} onRetry={retry} />
  );

  return (
    <section class={editor.page}>
      <div class={editor.content}>
        <header class={editor.heading}>
          <h1 class={editor.title}>Personalization</h1>
        </header>
        <Await fallback={unavailable()}>
          {If(settings, {
            true: (loaded) =>
              For(
                loaded,
                ({ device, initial }) => <PersonalizationForm device={device} initial={initial} />,
                { key: "device" },
              ),
            false: unavailable,
          })}
        </Await>
      </div>
    </section>
  );
}
