import { Cell, For, If } from "retend";
import type { AsyncCell } from "retend";
import { FadeScroll } from "squire-ui";

import type { DesktopPluginEvent } from "@/platform/desktopClient";

import { PluginDetailPanelHeader } from "./PluginDetailPanelHeader";

import classes from "./Plugins.module.css";

interface PluginEventListProps {
  events: DesktopPluginEvent[] | AsyncCell<DesktopPluginEvent[]>;
}

function deliveryLabel(delivery: DesktopPluginEvent["delivery"]): string {
  if (delivery === "push") return "Live";
  if (delivery === "poll") return "Polled";
  return "Not supported";
}

function formatFilterSummary(filters: DesktopPluginEvent["filters"]): string | null {
  if (filters.length === 0) return null;
  return `Filters: ${filters.map((field) => field.label || field.name).join(", ")}`;
}

export function PluginEventList(props: PluginEventListProps) {
  const { events } = props;
  const search = Cell.source("");
  const filteredEvents = Cell.derivedAsync(async (get) => {
    const query = get(search).trim().toLowerCase();
    const list = Array.isArray(events) ? events : await get(events);
    if (query === "") return list;
    return list.filter((event) =>
      [
        event.name,
        event.id,
        event.description,
        deliveryLabel(event.delivery),
        event.delivery ?? "",
        ...event.filters.flatMap((field) => [field.label, field.name]),
      ]
        .join(" ")
        .toLowerCase()
        .includes(query),
    );
  });
  const isFilteredEmpty = Cell.derivedAsync(
    async (get) => get(search).trim() !== "" && (await get(filteredEvents)).length === 0,
  );
  const queryLabel = Cell.derived(() => search.get().trim());

  return (
    <div class={classes.detailPanel}>
      <PluginDetailPanelHeader
        search={search}
        placeholder="Search events"
        onSearchChange={(next) => search.set(next)}
      />
      <FadeScroll>
        {If(isFilteredEmpty, {
          true: () => (
            <div class={classes.filteredEmpty}>
              <span>No events matching &ldquo;{queryLabel}&rdquo;</span>
              <button type="button" onClick={() => search.set("")}>
                Clear search
              </button>
            </div>
          ),
          false: () => (
            <ul class={classes.detailList}>
              {For(
                filteredEvents,
                (event) => {
                  const delivery = deliveryLabel(event.delivery);
                  const filterSummary = formatFilterSummary(event.filters);
                  const unsupported = event.delivery === null ? "true" : undefined;
                  return (
                    <li data-kind="event" class={classes.detailRow}>
                      <div class={classes.detailRowText}>
                        <div class={classes.detailRowTitle}>
                          <h2 title={event.name}>{event.name}</h2>
                        </div>
                        {If(Boolean(event.description), () => (
                          <p title={event.description}>{event.description}</p>
                        ))}
                        {If(filterSummary, (summary) => (
                          <p title={summary} class={classes.detailEventMeta}>
                            {summary}
                          </p>
                        ))}
                      </div>
                      <span data-unsupported={unsupported} class={classes.detailEventDelivery}>
                        {delivery}
                      </span>
                    </li>
                  );
                },
                { key: "id" },
              )}
            </ul>
          ),
        })}
      </FadeScroll>
    </div>
  );
}
