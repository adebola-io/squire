import { Select as InnateSelect, type SelectOptionProps, type SelectProps } from "innate-ui";
import type { JSX } from "retend/jsx-runtime";

import { Icon } from "../../icons/Icon";
import classes from "./Select.module.css";

type SingleSelectProps<Value extends string> = Extract<SelectProps<Value>, { multiple?: false }>;
type MultipleSelectProps<Value extends string> = Extract<SelectProps<Value>, { multiple: true }>;

/**
 * Innate's select in Squire's form-field frame, matching `Input` and `Textarea` in width, height,
 * border and focus treatment, with a full-width listbox matching the trigger width.
 */
function SelectRoot<Value extends string>(props: SingleSelectProps<Value>): JSX.Template;
function SelectRoot<Value extends string>(props: MultipleSelectProps<Value>): JSX.Template;
function SelectRoot<Value extends string>(props: SelectProps<Value>): JSX.Template {
  const { class: className, children, ...rest } = props;
  const innateProps = rest as SingleSelectProps<Value>;

  return (
    <InnateSelect {...innateProps} class={[classes.select, className]}>
      <InnateSelect.CaretIcon>
        <Icon name="caret" class={classes.caret} />
      </InnateSelect.CaretIcon>
      <InnateSelect.CheckIcon>
        <Icon name="checkmark" class={classes.check} />
      </InnateSelect.CheckIcon>
      {children}
    </InnateSelect>
  );
}

type SelectParts = {
  Option: typeof InnateSelect.Option;
  CaretIcon: typeof InnateSelect.CaretIcon;
  CheckIcon: typeof InnateSelect.CheckIcon;
};

export const Select: typeof SelectRoot & SelectParts = Object.assign(SelectRoot, {
  Option: InnateSelect.Option,
  CaretIcon: InnateSelect.CaretIcon,
  CheckIcon: InnateSelect.CheckIcon,
});
export type { SelectOptionProps, SelectProps };
