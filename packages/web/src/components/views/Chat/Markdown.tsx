import { Cell, If } from "retend";

import { LOCAL_DEVICE, type DeviceId } from "@/platform/deviceScope";
import { useDevices } from "@/scopes/DevicesScope";

import { peekMarkdown, renderMarkdown } from "./markdownRender";
import { renderHtmlFragment, type MarkdownRenderContext } from "./MarkdownTree";

import "./richHTML.css";
import classes from "./Chat.module.css";

interface MarkdownProps {
  text: string;
  class?: string;
  interactive?: boolean;
  /** The computer the text came from; its attachments and file links are served there. */
  device?: DeviceId;
}

/** Render a prepared Markdown tree synchronously; otherwise render once highlighting finishes. */
export function Markdown(props: MarkdownProps) {
  const { text, class: className, interactive = false, device = LOCAL_DEVICE } = props;
  const mode = interactive ? "rich" : "plain";
  const { choices } = useDevices();
  // Another computer's file links cannot be opened from here; their tooltip names where they live.
  const remoteTitle = Cell.derived(() => {
    const name = choices.get().find((choice) => choice.id === device)?.name;
    return `On ${name ?? "another computer"}`;
  });
  const ctx: MarkdownRenderContext = {
    interactive,
    device,
    remoteTitle,
    insideLink: false,
    tabs: null,
    form: null,
  };
  const tree =
    peekMarkdown(text, interactive, device) ??
    Cell.derivedAsync(async () => renderMarkdown(text, interactive, device));

  return (
    <div data-mode={mode} class={[classes.answer, className]}>
      {If(tree, (fragment) => renderHtmlFragment(fragment, ctx))}
    </div>
  );
}
