import { Cell, If } from "retend";
import { Button } from "squire-ui";

import type { useBrowserViewer } from "./useBrowserViewer";

import classes from "./Browser.module.css";

interface BrowserFooterProps {
  view: ReturnType<typeof useBrowserViewer>;
  error: Cell<string | null>;
}

export function BrowserFooter(props: BrowserFooterProps) {
  const { view, error } = props;
  const { status, detachError, otherController, reducedDetail, claimControl, overview } = view;
  const feedback = Cell.derived(() => detachError.get() ?? error.get() ?? status.get());
  // Ownership and sustained reduced detail are reflected in status.
  const notice = Cell.derived(() =>
    otherController.get()
      ? "Another viewer is controlling this tab."
      : reducedDetail.get()
        ? "Showing reduced detail to keep the stream responsive."
        : null,
  );
  const message = Cell.derived(() =>
    overview.get() ? (detachError.get() ?? error.get()) : (feedback.get() ?? notice.get()),
  );
  return If(message, (text) => (
    <footer role="status" class={classes.footer}>
      {text}
      {If(otherController, () => (
        <Button variant="ghost" type="button" onClick={claimControl}>
          Take control
        </Button>
      ))}
    </footer>
  ));
}
