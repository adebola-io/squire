import { Textarea } from "squire-ui";

import { BrowserFooter } from "./BrowserFooter";
import { BrowserStage } from "./BrowserStage";
import { BrowserToolbar } from "./BrowserToolbar";
import { BrowserViewportNotice } from "./BrowserViewportNotice";
import { useBrowserViewer, type BrowserViewerProps } from "./useBrowserViewer";

import classes from "./Browser.module.css";

export function BrowserViewer(props: BrowserViewerProps) {
  const { kind, id, tabs, onClose, error } = props;
  const view = useBrowserViewer(props);
  const { keyboard, fieldInput, fieldKeyDown, fieldCompositionStart, fieldCompositionEnd, paste } =
    view;

  return (
    <div class={classes.viewer}>
      <BrowserToolbar view={view} kind={kind} id={id} tabs={tabs} onClose={onClose} />
      <BrowserViewportNotice view={view} />
      <BrowserStage view={view} onClose={onClose} />
      <BrowserFooter view={view} error={error} />
      <Textarea
        ref={keyboard}
        aria-label="Type into browser page"
        autoCapitalize="off"
        autoCorrect="off"
        class={classes.mobileKeyboard}
        onInput={fieldInput}
        onKeyDown={fieldKeyDown}
        onPaste={paste}
        onCompositionStart={fieldCompositionStart}
        onCompositionEnd={fieldCompositionEnd}
      />
    </div>
  );
}
