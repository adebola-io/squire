import { Toast } from "innate-ui";
import type { Cell } from "retend";
import { Icon } from "squire-ui";

import classes from "./ErrorToast.module.css";

/** Anything an action reports when it fails. */
type Failure = Error | string | null;
/** Async cells hand over a promise first, then the value they resolved to. */
type FailureValue = Failure | Promise<Failure>;

/** Errors stay long enough to read but still clear themselves. */
const TOAST_MS = 8000;
/** A repeat of the same message sooner than this is the same failure still being reported. */
const REPEAT_MS = 1000;

interface ErrorToastProps {
  /** Failure reported by one action; a null value clears it. */
  error: Cell<FailureValue>;
}

/**
 * Show an action's failure as a toast instead of inline text, and render nothing. A page-level
 * failure that needs a retry belongs in `LoadingState`; a field's validation message belongs beside
 * its input.
 */
export function ErrorToast(props: ErrorToastProps) {
  const { showToast } = Toast.useToast();
  const { error } = props;
  let shown: string | null = null;
  let shownAt = 0;
  const report = (failure: FailureValue) => {
    if (failure === null) {
      shown = null;
      return;
    }
    // A pending async failure reports again once it settles.
    const text =
      failure instanceof Error ? failure.message : typeof failure === "string" ? failure : null;
    if (text === null) return;
    const now = Date.now();
    if (text === shown && now - shownAt < REPEAT_MS) return;
    shown = text;
    shownAt = now;
    // Innate's toast is a two-column card: an icon slot tinted by the tone, then the message. Text
    // alone leaves the card wide and empty, so give the failure its mark.
    void showToast({
      content: (
        <>
          <Toast.Icon>
            <Icon name="alert" />
          </Toast.Icon>
          <Toast.Content>
            <span class={classes.message}>{text}</span>
          </Toast.Content>
        </>
      ),
      tone: "danger",
      duration: TOAST_MS,
    });
  };
  error.listen(report);
  report(error.peek());
  return null;
}
