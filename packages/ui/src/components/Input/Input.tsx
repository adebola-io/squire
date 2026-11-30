import { Input as InnateInput } from "innate-ui";
import type { JSX } from "retend/jsx-runtime";

import classes from "./Input.module.css";

type InputType = JSX.InputTypeHTMLAttribute;
type InnateInputProps<T extends InputType> = Parameters<typeof InnateInput<T>>[0];

interface InputProps<T extends InputType> extends InnateInputProps<T> {
  class?: InnateInputProps<T>["class"];
  autoComplete?: string;
}

/**
 * Innate's input in Squire's frame. `Input.Start` and `Input.End` children add content inside
 * the frame before or after the value, such as a unit; `class` then styles the frame.
 */
function InputRoot<T extends InputType>(props: InputProps<T>) {
  const { class: className, children, ...rest } = props;
  const innateProps = rest as InnateInputProps<T>;

  if (children === undefined) {
    return <InnateInput {...innateProps} class={[classes.input, className]} />;
  }
  return (
    <span class={[classes.input, classes.adorned, className]}>
      <InnateInput {...innateProps} class={classes.adornedValue}>
        {children}
      </InnateInput>
    </span>
  );
}

type InputParts = {
  Start: typeof InnateInput.Start;
  End: typeof InnateInput.End;
};

export const Input: typeof InputRoot & InputParts = Object.assign(InputRoot, {
  Start: InnateInput.Start,
  End: InnateInput.End,
});
export type { InputProps };
