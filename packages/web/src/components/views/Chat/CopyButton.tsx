import { Cell, If } from "retend";
import { Icon } from "squire-ui";

import { useCopyFeedback } from "@/utils/hooks";

import classes from "./Chat.module.css";

/** Duration of the copied-state indicator. */
const COPIED_MS = 1500;

interface CopyButtonProps {
  /** Read on click to copy the latest text. */
  text: () => string;
  label: string;
  /** Replaces the message-action styling, for copy controls set inside content. */
  class?: string;
}

/** Copy text and show a checkmark on success. */
export function CopyButton(props: CopyButtonProps) {
  const { text, label, class: className = classes.actionButton } = props;
  const { copied, copy: write } = useCopyFeedback(COPIED_MS);
  const title = Cell.derived(() => {
    return copied.get() ? "Copied" : label;
  });

  const copy = () => {
    void write(text());
  };

  return (
    <button
      type="button"
      title={title}
      aria-label={title}
      data-done={copied}
      class={className}
      onClick={copy}
    >
      {If(copied, {
        true: () => {
          return <Icon name="checkmark" aria-hidden="true" />;
        },
        false: () => {
          return <Icon name="copy" aria-hidden="true" />;
        },
      })}
    </button>
  );
}
