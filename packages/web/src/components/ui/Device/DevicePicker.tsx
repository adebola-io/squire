import { Menu } from "innate-ui";
import { Cell, For, If } from "retend";
import { Icon, Select, Skeleton } from "squire-ui";

import { DeviceIcon } from "@/components/ui/DeviceIcon/DeviceIcon";
import { OptionsMenuContent, OptionsMenuSeparator } from "@/components/ui/OptionsMenu";
import { LOCAL_DEVICE, type DeviceId } from "@/platform/deviceScope";
import { useDevices, type DeviceChoice } from "@/scopes/DevicesScope";

import { DeviceMenuRow } from "./DeviceMenuRow";

import classes from "./Device.module.css";

/** A row is kept only while its computer's state is unchanged; going online or offline, or being
 * paired, draws it again, since its mark and availability are fixed when it is drawn. */
const rowKey = (choice: DeviceChoice) => `${choice.id}|${choice.online}|${choice.unpaired}`;

const choiceDetail = (choice: DeviceChoice) => {
  if (choice.id === LOCAL_DEVICE) return "This computer";
  return choice.offline ? "Offline" : "Online";
};

function useDevicePickerState(value: Cell<DeviceId>, label: string) {
  const { choices, loaded, refresh } = useDevices();
  const open = Cell.source(false);
  // This computer and the paired ones. One that is not paired yet is set up in Settings.
  const offered = Cell.derived(() => choices.get().filter((choice) => !choice.unpaired));
  // This computer leads the menu, divided from the paired ones, so the one you are on reads as
  // a place of its own rather than another entry in the list.
  const local = Cell.derived(
    () => offered.get().find((choice) => choice.id === LOCAL_DEVICE) ?? null,
  );
  const others = Cell.derived(() => offered.get().filter((choice) => choice.id !== LOCAL_DEVICE));
  const severalOthers = Cell.derived(() => others.get().length > 0);
  const current = Cell.derived(
    () => offered.get().find((choice) => choice.id === value.get()) ?? null,
  );
  const name = Cell.derived(() => {
    const choice = current.get();
    if (choice !== null) return choice.name;
    return value.get() === LOCAL_DEVICE ? "This computer" : "another computer";
  });
  const description = Cell.derived(() => `${label}: ${name.get()}`);
  const pending = Cell.derived(() => !loaded.get());
  // A computer may have been set up elsewhere, or gone offline, since the list was read.
  const opened = (next: boolean) => {
    open.set(next);
    if (next) refresh();
  };
  return {
    open,
    offered,
    local,
    others,
    severalOthers,
    current,
    name,
    description,
    pending,
    opened,
  };
}

interface DevicePickerProps {
  /** Optional id for the trigger control so a surrounding `Field.Label` targets it. */
  id?: string;
  /** The chosen computer. */
  value: Cell<DeviceId>;
  onChange: (device: DeviceId) => void;
  /** What the choice is for, such as "Run on". Read out and shown on hover, not on screen: the
   * place the picker sits in already says what it is for. */
  label: string;
  /** The trigger's class, so the picker can take the look of the controls beside it (e.g. composer
   * or corner switcher). When omitted, the picker renders as a full-width form `Select`. */
  class?: string;
  /** The caret's class, for custom triggers. */
  caretClass?: string;
  /** False where the controls beside it show no caret either, as in the composer. */
  caret?: boolean;
  /** The name's class, so a tight place can show the computer by its icon alone. */
  nameClass?: string;
  /** Which side the menu opens on (custom trigger mode). */
  side?: "top" | "bottom";
  align?: "start" | "end";
  /** What leads the trigger: the computer's icon, or a dot that says whether it is reachable. */
  mark?: "icon" | "presence";
  /** Draw a dot on each reachable computer in the menu. The composer asks for it; the settings
   * corner leaves its rows plain. */
  presence?: boolean;
}

interface PickerFaceProps {
  current: Cell<DeviceChoice | null>;
  name: Cell<string>;
  pending: Cell<boolean>;
  mark: "icon" | "presence";
  caret: boolean;
  caretClass: string;
  nameClass?: string;
}

/** What a custom trigger shows: the chosen computer's mark and name, or their shapes while loading. */
function PickerFace(props: PickerFaceProps) {
  const { current, name, pending, mark, caret, caretClass, nameClass } = props;
  const offline = Cell.derived(() => current.get()?.offline ?? false);
  const caretIcon = () =>
    If(caret, () => <Icon name="caret" aria-hidden="true" class={caretClass} />);
  // Hold the row's shape while the computers are read, so it does not name one computer and then
  // another, and so nothing beside it moves when they arrive.
  return If(pending, {
    true: () => (
      <>
        <Skeleton class={classes.pickerMarkSkeleton} />
        <Skeleton class={classes.pickerNameSkeleton} />
        {caretIcon()}
      </>
    ),
    false: () => (
      <>
        {If(mark === "presence", {
          true: () => <span data-offline={offline} aria-hidden="true" class={classes.presence} />,
          false: () =>
            If(current, {
              true: (choice) => <DeviceIcon kind={choice.kind} />,
              false: () => <DeviceIcon kind={null} />,
            }),
        })}
        <span class={[classes.pickerName, nameClass]}>{name}</span>
        {caretIcon()}
      </>
    ),
  });
}

/** Chooses the computer something happens on: this one, or a paired one. Uses `squire-ui`'s
 * `Select` inside forms (matching every other form select in width, height and listbox width),
 * and a compact menu trigger where a caller supplies its own trigger styling. */
export function DevicePicker(props: DevicePickerProps) {
  const {
    id,
    value,
    onChange,
    label,
    class: customTriggerClass,
    caretClass = classes.pickerCaret,
    caret = true,
    nameClass,
    side = "bottom",
    align = "start",
    mark = "icon",
    presence = false,
  } = props;
  const state = useDevicePickerState(value, label);
  const choose = (choice: DeviceChoice) => onChange(choice.id);
  const row = (choice: DeviceChoice) => (
    <DeviceMenuRow choice={choice} value={value} showPresence={presence} onChoose={choose} />
  );

  if (customTriggerClass === undefined) {
    const selectId = id ?? `device-picker-${label.toLowerCase().replace(/\s+/g, "-")}`;
    return (
      <Select<DeviceId>
        id={selectId}
        value={value}
        open={state.open}
        aria-label={label}
        placeholder="This computer"
        onOpenChange={state.opened}
        onChange={onChange}
      >
        {For(
          state.offered,
          (choice) => (
            <Select.Option value={choice.id} textValue={choice.name} disabled={choice.offline}>
              <span class={classes.optionRow}>
                <DeviceIcon kind={choice.kind} />
                <span class={classes.optionCopy}>
                  <span class={classes.optionName}>{choice.name}</span>
                  <span class={classes.optionDetail}>{choiceDetail(choice)}</span>
                </span>
              </span>
            </Select.Option>
          ),
          { key: rowKey },
        )}
      </Select>
    );
  }

  return (
    <div class={classes.picker}>
      <Menu side={side} align={align} open={state.open} onOpenChange={state.opened}>
        <Menu.Trigger>
          <button
            id={id}
            type="button"
            aria-label={state.description}
            title={state.description}
            aria-busy={state.pending}
            class={customTriggerClass}
          >
            <PickerFace
              current={state.current}
              name={state.name}
              pending={state.pending}
              mark={mark}
              caret={caret}
              caretClass={caretClass}
              nameClass={nameClass}
            />
          </button>
        </Menu.Trigger>
        <OptionsMenuContent aria-label={label} class={classes.menu}>
          {If(state.local, row)}
          {If(state.severalOthers, () => (
            <OptionsMenuSeparator />
          ))}
          {For(state.others, row, { key: rowKey })}
        </OptionsMenuContent>
      </Menu>
    </div>
  );
}
