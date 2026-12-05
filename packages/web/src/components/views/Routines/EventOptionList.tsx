import { Cell, For, If } from "retend";
import { FadeScroll, Field, Radio, Select } from "squire-ui";

import type { EventOption } from "@/platform/desktopEvents";

import {
  formatEventDeliveryBadge,
  normalizePollInterval,
  pollIntervalOptions,
} from "./eventTriggerUtils";

import classes from "./Routines.module.css";

interface EventCadenceRowProps {
  event: EventOption;
  seconds: Cell<number | null>;
  onChange: (seconds: number) => void;
}

/** How often a polled event is checked, from the cadences the plugin allows. */
function EventCadenceRow(props: EventCadenceRowProps) {
  const { event, seconds, onChange } = props;
  const options = pollIntervalOptions(event);
  const value = Cell.derived(() => String(normalizePollInterval(event, seconds.get())));
  const handleChange = (next: string) => onChange(Number(next));

  return (
    <Field id="event-poll-interval" class={classes.cadenceRow}>
      <Field.Label class={classes.formRowLabel}>Check every</Field.Label>
      <Select id="event-poll-interval-select" value={value} onChange={handleChange}>
        {For(options, (option) => (
          <Select.Option value={String(option.seconds)}>{option.label}</Select.Option>
        ))}
      </Select>
    </Field>
  );
}

interface EventOptionListProps {
  events: Cell<EventOption[]>;
  selectedId: Cell<string>;
  selectedEvent: Cell<EventOption | null>;
  pollIntervalSeconds: Cell<number | null>;
  onChoose: (event: EventOption) => void;
  onPollIntervalChange: (seconds: number) => void;
}

/** "Event": one radio card per event the plugin publishes. An event that needs an always-on
 * webhook receiver is shown, but cannot be chosen. */
export function EventOptionList(props: EventOptionListProps) {
  const { events, selectedId, selectedEvent, pollIntervalSeconds } = props;
  const { onChoose, onPollIntervalChange } = props;
  const polled = Cell.derived(() => {
    const event = selectedEvent.get();
    return event?.delivery === "poll" ? event : null;
  });

  const handleChange = (id: string) => {
    const event = events.peek().find((item) => item.id === id);
    if (event) onChoose(event);
  };

  return (
    <section aria-labelledby="event-options-heading" class={classes.stepSection}>
      <h2 id="event-options-heading" class={classes.sectionHeading}>
        Event
      </h2>
      <FadeScroll class={[classes.choiceScroll, classes.eventScroll]}>
        <Radio
          name="routine-event"
          value={selectedId}
          ariaLabelledBy="event-options-heading"
          class={classes.eventList}
          onChange={handleChange}
        >
          {For(
            events,
            (event) => {
              const badge = formatEventDeliveryBadge(event);
              return (
                <Radio.Item
                  value={event.id}
                  disabled={event.delivery === null}
                  class={classes.eventOption}
                >
                  <span class={classes.choiceCopy}>
                    <span class={classes.eventTop}>
                      <span title={event.name} class={classes.choiceName}>
                        {event.name}
                      </span>
                      {If(badge, (label) => (
                        <span class={classes.cadence}>{label}</span>
                      ))}
                    </span>
                    {If(event.description, (description) => (
                      <span title={description} class={classes.choiceDetail}>
                        {description}
                      </span>
                    ))}
                  </span>
                </Radio.Item>
              );
            },
            { key: "id" },
          )}
        </Radio>
      </FadeScroll>
      {If(polled, (event) => (
        <EventCadenceRow
          event={event}
          seconds={pollIntervalSeconds}
          onChange={onPollIntervalChange}
        />
      ))}
    </section>
  );
}
