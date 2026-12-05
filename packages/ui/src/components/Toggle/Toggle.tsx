import { Toggle as InnateToggle, type ToggleProps as InnateToggleProps } from "innate-ui";
import { If } from "retend";
import type { JSX } from "retend/jsx-runtime";

import classes from "./Toggle.module.css";

interface ToggleProps extends Omit<InnateToggleProps, "value" | "label" | "disabled"> {
  on: JSX.ValueOrCellOrPromise<boolean>;
  disabled?: JSX.ValueOrCellOrPromise<boolean>;
}

export function Toggle(props: ToggleProps) {
  const { on, class: className, disabled: disabledProp = false, onChange, title, ...rest } = props;
  const label = (title ?? "Toggle") as JSX.ValueOrCell<string>;

  const renderToggle = (value: boolean, disabled: boolean) => (
    <span class={classes.root}>
      <InnateToggle
        {...rest}
        value={value}
        disabled={disabled}
        label={label}
        class={[classes.input, className]}
        title={title}
        onChange={onChange}
      />
    </span>
  );

  const renderValue = (value: boolean) =>
    If(disabledProp, {
      true: () => renderToggle(value, true),
      false: () => renderToggle(value, false),
    });

  return If(on, {
    true: () => renderValue(true),
    false: () => renderValue(false),
  });
}
