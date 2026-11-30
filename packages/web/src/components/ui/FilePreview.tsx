import { For } from "retend";

import { CodeLine } from "./CodeTokens";
import type { FilePreviewModel, PreviewLine } from "./previewRows";

import classes from "./FileToolDetails.module.css";

/** Unified-diff markers for each row type. */
const MARKERS: Record<PreviewLine["kind"], string> = {
  add: "+",
  remove: "-",
  context: "",
  gap: "",
};

interface FilePreviewProps {
  preview: FilePreviewModel;
}

/** Render preview rows prepared with the tool call. */
export function FilePreview(props: FilePreviewProps) {
  const { preview } = props;
  return (
    <pre data-mode={preview.mode} class={classes.code}>
      <code>
        {For(preview.lines, (line) => (
          <span data-kind={line.kind} class={classes.codeLine}>
            <span class={classes.codeNumber}>{line.label}</span>
            <span aria-hidden="true" class={classes.codeMarker}>
              {MARKERS[line.kind]}
            </span>
            <span class={classes.codeText}>
              <CodeLine spans={line.tokens} />
            </span>
          </span>
        ))}
      </code>
    </pre>
  );
}
