import { AsyncCell, Cell } from "retend";
import { Icon } from "squire-ui";

import { ErrorToast } from "@/components/ui/ErrorToast";
import { updateProvider } from "@/platform/desktopClient";
import type { DesktopProviderProfile } from "@/platform/desktopClient";
import { useLiveValue } from "@/utils/fieldValue";

import { useSettings } from "./SettingsScope";

import classes from "./Providers.module.css";

interface ProviderTitleProps {
  /** Initial provider record. */
  initial: DesktopProviderProfile;
  /** Current provider record. */
  profile: AsyncCell<DesktopProviderProfile | null>;
}

/**
 * Editable provider title. Save on Enter or blur, restore on Escape, and preserve focus while
 * saving.
 */
export function ProviderTitle(props: ProviderTitleProps) {
  const { initial, profile } = props;
  const { device, refreshProviders } = useSettings();
  // Latest name reported by the server: the display fallback and the rename baseline.
  const savedName = Cell.source(initial.displayName);
  // Null while the field follows the saved name, a string while it holds unsaved typing.
  const draft = Cell.source<string | null>(null);
  const rename = Cell.task(async (name: string) => {
    const current = (await profile.get()) ?? initial;
    // Update only the name; omitted credential fields preserve saved values.
    await updateProvider(device.get(), current.id, {
      displayName: name,
      kind: current.kind,
      baseUrl: current.baseUrl,
    });
    savedName.set(name);
    refreshProviders();
  });
  const value = Cell.derived(() => {
    return draft.get() ?? savedName.get();
  });
  const inputRef = useLiveValue(value);

  const commit = () => {
    const next = (draft.get() ?? savedName.get()).trim();
    if (next === "" || next === savedName.get()) {
      draft.set(null);
      return;
    }
    if (!rename.pending.get()) {
      void rename.runWith(next);
    }
  };
  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key === "Enter") {
      commit();
      return;
    }
    if (event.key === "Escape") {
      draft.set(null);
    }
  };
  const onBlur = () => {
    commit();
  };
  // Follow a name saved elsewhere until the field is edited, and retire the draft once the
  // server holds the typed name.
  profile.listen(async (current) => {
    const latest = await current;
    if (latest !== null) savedName.set(latest.displayName);
  });
  savedName.listen((name) => {
    const typed = draft.peek();
    if (typed !== null && typed.trim() === name) draft.set(null);
  });

  return (
    <div class={classes.titleBlock}>
      <label title="Rename provider" class={classes.titleField}>
        <input
          ref={inputRef}
          value={value}
          aria-label="Provider name"
          aria-busy={rename.pending}
          class={classes.titleInput}
          onInput={(event) => {
            draft.set((event.currentTarget as HTMLInputElement).value);
          }}
          onKeyDown={onKeyDown}
          onBlur={onBlur}
        />
        <Icon name="edit" aria-hidden="true" class={classes.titleEditIcon} />
      </label>
      <ErrorToast error={rename.error} />
    </div>
  );
}
