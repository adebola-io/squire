import { Menu } from "innate-ui";
import { Cell, For, If } from "retend";
import { Button, Field, Icon, Input, Select } from "squire-ui";

import { OptionsMenuContent, OptionsMenuItem } from "@/components/ui/OptionsMenu";
import type { EventFilterField, FilterOperator } from "@/platform/desktopEvents";

import type { EventFilterDraft } from "./eventTriggerUtils";
import { IconButton } from "./RoutineParts";

import classes from "./Routines.module.css";

interface EventFilterRowProps {
  row: EventFilterDraft;
  field: EventFilterField | undefined;
  suggestions: Cell<Record<string, string[]>>;
  onUpdate: (key: string, patch: Partial<EventFilterDraft>) => void;
  onRemove: (key: string) => void;
}

/** A field's name, how it is compared, the comma-separated values it is compared with, and remove. */
function EventFilterRow(props: EventFilterRowProps) {
  const { row, field, suggestions, onUpdate, onRemove } = props;
  const fieldId = `event-filter-${row.key}`;
  const operators = field?.operators ?? [];
  const placeholder = Cell.derived(() => {
    const known = [
      ...new Set([...(field?.options ?? []), ...(suggestions.get()[row.field] ?? [])]),
    ];
    return known.length > 0 ? known.join(", ") : (field?.placeholder ?? "Any value");
  });

  const handleOperatorChange = (operator: FilterOperator) => onUpdate(row.key, { operator });
  const handleValueChange = (rawValue: string) => onUpdate(row.key, { rawValue });
  const handleRemove = () => onRemove(row.key);

  return (
    <div class={classes.filterRow}>
      <Select<FilterOperator>
        id={`${fieldId}-operator`}
        value={row.operator}
        aria-label={`${row.label} operator`}
        onChange={handleOperatorChange}
      >
        {For(operators, (operator) => (
          <Select.Option value={operator.value}>{operator.label}</Select.Option>
        ))}
      </Select>
      <Field id={fieldId} class={classes.filterField}>
        <Field.Label class={classes.filterName}>{row.label}</Field.Label>
        <Input
          type="text"
          value={row.rawValue}
          placeholder={placeholder}
          class={[classes.finput, classes.filterValue]}
          onChange={handleValueChange}
        />
      </Field>
      <IconButton icon="trash" label={`Remove ${row.label} filter`} onClick={handleRemove} />
    </div>
  );
}

interface AddFilterControlProps {
  unusedFields: Cell<EventFilterField[]>;
  onAdd: (fieldName?: string) => void;
}

/** Adds the sole remaining field directly, or lets the user pick which field to filter on. */
function AddFilterControl(props: AddFilterControlProps) {
  const { unusedFields, onAdd } = props;
  const multiple = Cell.derived(() => unusedFields.get().length > 1);
  const addFirst = () => onAdd();

  return If(multiple, {
    true: () => (
      <Menu side="bottom" align="start">
        <Menu.Trigger>
          <Button variant="outline" class={[classes.actionButton, classes.addFilter]}>
            <Icon name="plus" aria-hidden="true" />
            <span>Add filter</span>
          </Button>
        </Menu.Trigger>
        <OptionsMenuContent aria-label="Choose a filter field">
          {For(
            unusedFields,
            (field) => (
              <OptionsMenuItem onClick={() => onAdd(field.name)}>{field.label}</OptionsMenuItem>
            ),
            { key: "name" },
          )}
        </OptionsMenuContent>
      </Menu>
    ),
    false: () => (
      <Button
        variant="outline"
        class={[classes.actionButton, classes.addFilter]}
        onClick={addFirst}
      >
        <Icon name="plus" aria-hidden="true" />
        <span>Add filter</span>
      </Button>
    ),
  });
}

interface EventFilterRowsProps {
  fields: Cell<EventFilterField[]>;
  rows: Cell<EventFilterDraft[]>;
  unusedFields: Cell<EventFilterField[]>;
  suggestions: Cell<Record<string, string[]>>;
  error: Cell<string | null>;
  onAdd: (fieldName?: string) => void;
  onRemove: (key: string) => void;
  onUpdate: (key: string, patch: Partial<EventFilterDraft>) => void;
}

/** "Filters": optional rules narrowing which occurrences trigger the routine. */
export function EventFilterRows(props: EventFilterRowsProps) {
  const { fields, rows, unusedFields, suggestions, error, onAdd, onRemove, onUpdate } = props;
  const hasFields = Cell.derived(() => fields.get().length > 0);
  const hasRows = Cell.derived(() => rows.get().length > 0);
  const canAdd = Cell.derived(() => unusedFields.get().length > 0);

  return (
    <>
      {If(hasFields, () => (
        <section aria-labelledby="event-filters-heading" class={classes.stepSection}>
          <h2 id="event-filters-heading" class={classes.sectionHeading}>
            Filters
          </h2>
          {If(hasRows, () => (
            <div class={classes.filterList}>
              {For(
                rows,
                (row) => (
                  <EventFilterRow
                    row={row}
                    field={fields.peek().find((field) => field.name === row.field)}
                    suggestions={suggestions}
                    onUpdate={onUpdate}
                    onRemove={onRemove}
                  />
                ),
                { key: "key" },
              )}
            </div>
          ))}
          {If(canAdd, () => (
            <AddFilterControl unusedFields={unusedFields} onAdd={onAdd} />
          ))}
        </section>
      ))}
      {If(error, (message) => (
        <div class={classes.stepSection}>
          <p role="alert" class={classes.ferror}>
            <Icon name="alert" aria-hidden="true" />
            <span>{message}</span>
          </p>
        </div>
      ))}
    </>
  );
}
