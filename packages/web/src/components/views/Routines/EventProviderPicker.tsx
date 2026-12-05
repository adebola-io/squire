import { Cell, For, If } from "retend";
import { Button, FadeScroll, SearchInput } from "squire-ui";

import { pluginIconUrl } from "@/platform/desktopClient";
import type { EventSourceView } from "@/platform/desktopEvents";
import type { DeviceId } from "@/platform/deviceScope";
import { useColorScheme } from "@/scopes/ColorSchemeScope";

import { SheetHeader } from "./RoutineParts";

import classes from "./Routines.module.css";

interface EventProviderPickerProps {
  device: DeviceId;
  sources: Cell<EventSourceView[]>;
  loading: Cell<boolean>;
  error: Cell<string | null>;
  backLabel: string;
  onBack: () => void;
  onClose: () => void;
  onRetry: () => void;
  onSelect: (source: EventSourceView) => void;
}

function filterSources(list: EventSourceView[], rawQuery: string): EventSourceView[] {
  const q = rawQuery.trim().toLowerCase();
  if (!q) return list;
  return list.filter(
    (s) =>
      s.pluginName.toLowerCase().includes(q) ||
      s.events.some((ev) => ev.name.toLowerCase().includes(q)),
  );
}

interface EventPluginRowProps {
  device: DeviceId;
  source: EventSourceView;
  onSelect: (source: EventSourceView) => void;
}

/** One plugin in the picker: its icon for the current color scheme, name and events. */
function EventPluginRow(props: EventPluginRowProps) {
  const { device, source, onSelect } = props;
  const colorScheme = useColorScheme();
  const iconSrc = Cell.derived(() => pluginIconUrl(device, source.pluginId, colorScheme.get()));
  const detail = source.enabled
    ? source.events.map((ev) => ev.name).join(", ")
    : "Plugin is disabled";
  const handleSelect = () => onSelect(source);

  return (
    <li>
      <Button
        variant="ghost"
        disabled={!source.enabled}
        class={classes.pluginButton}
        onClick={handleSelect}
      >
        <img src={iconSrc} alt="" class={classes.brandIcon} />
        <span class={classes.choiceCopy}>
          <span title={source.pluginName} class={classes.choiceName}>
            {source.pluginName}
          </span>
          <span title={detail} class={classes.choiceDetail}>
            {detail}
          </span>
        </span>
      </Button>
    </li>
  );
}

/** "Add plugin event": the installed plugins that publish events, searchable. */
export function EventProviderPicker(props: EventProviderPickerProps) {
  const { device, sources, loading, error, backLabel, onBack, onClose, onRetry, onSelect } = props;
  const query = Cell.source("");
  const filtered = Cell.derived(() => filterSources(sources.get(), query.get()));
  // Plugins already listed stay on screen while the list refreshes; the note shows only when
  // there is nothing to show yet.
  const hasSources = Cell.derived(() => sources.get().length > 0);
  const firstLoad = Cell.derived(() => loading.get() && !hasSources.get());
  const ready = Cell.derived(
    () => (!loading.get() && error.get() === null) || (loading.get() && hasSources.get()),
  );
  const isEmpty = Cell.derived(() => ready.get() && filtered.get().length === 0);
  const showList = Cell.derived(() => ready.get() && filtered.get().length > 0);
  const emptyText = Cell.derived(() =>
    sources.get().length === 0
      ? "No installed plugins publish events yet. Install an event-capable MCP or WASM plugin to trigger routines on events."
      : "No plugins match your search.",
  );

  return (
    <div class={classes.sheetForm}>
      <SheetHeader
        title="Add plugin event"
        backLabel={backLabel}
        onBack={onBack}
        onClose={onClose}
      />
      <section class={classes.stepSection}>
        <SearchInput
          model={query}
          placeholder="Search plugins…"
          label="Search installed plugins"
          class={classes.searchField}
        />
        <div class={classes.pickerBody}>
          {If(firstLoad, () => (
            <p role="status" class={classes.pickerNote}>
              Checking installed plugins for events…
            </p>
          ))}
          {If(error, (message) => (
            <div role="alert" class={classes.fgroup}>
              <p class={classes.pickerNote}>{message}</p>
              <Button variant="outline" class={classes.actionButton} onClick={onRetry}>
                Retry
              </Button>
            </div>
          ))}
          {If(isEmpty, () => (
            <p class={classes.pickerNote}>{emptyText}</p>
          ))}
          {If(showList, () => (
            <FadeScroll class={[classes.choiceScroll, classes.pluginScroll]}>
              <ul aria-label="Event plugins" class={classes.pluginList}>
                {For(
                  filtered,
                  (source) => (
                    <EventPluginRow device={device} source={source} onSelect={onSelect} />
                  ),
                  { key: "pluginId" },
                )}
              </ul>
            </FadeScroll>
          ))}
        </div>
      </section>
      <footer class={classes.sheetFoot}>
        <Button variant="ghost" data-tone="subtle" class={classes.button} onClick={onBack}>
          Cancel
        </Button>
      </footer>
    </div>
  );
}
