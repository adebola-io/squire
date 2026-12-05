import { If } from "retend";
import type { JSX } from "retend/jsx-runtime";
import { Button, Dialog, Icon, type IconName } from "squire-ui";

import classes from "./Routines.module.css";

type ButtonProps = Parameters<typeof Button>[0];

interface IconButtonProps extends ButtonProps {
  icon: IconName;
  label: JSX.ValueOrCell<string>;
}

/** A square ghost button with only an icon, named for assistive tech by `label`. */
export function IconButton(props: IconButtonProps) {
  const { icon, label, class: className, ...rest } = props;

  return (
    <Button
      {...rest}
      variant="ghost"
      title={label}
      aria-label={label}
      class={[classes.iconButton, className]}
    >
      <Icon name={icon} aria-hidden="true" />
    </Button>
  );
}

interface SheetHeaderProps {
  title: JSX.Children;
  /** A mark beside the title, such as a plugin's icon. Kept out of the title so it stays on the
   * title's line and the title can still truncate. */
  icon?: JSX.Children;
  /** Step sheets (the trigger editors) lead with a back button over a ruled header. */
  onBack?: () => void;
  backLabel?: string;
  /** Controls between the title and the close button, such as "Change". */
  actions?: JSX.Children;
  onClose: () => void;
}

export function SheetHeader(props: SheetHeaderProps) {
  const { title, icon, onBack, backLabel = "Back", actions, onClose } = props;
  const isStep = onBack !== undefined;
  const headClass = isStep ? classes.stepHead : classes.sheetHead;
  const handleBack = () => onBack?.();

  return (
    <header class={headClass}>
      {If(isStep, () => (
        <IconButton
          icon="arrow"
          label={backLabel}
          class={classes.backButton}
          onClick={handleBack}
        />
      ))}
      {icon}
      <Dialog.Title class={classes.sheetTitle}>{title}</Dialog.Title>
      {actions}
      <IconButton icon="cancel" label="Close dialog" onClick={onClose} />
    </header>
  );
}
