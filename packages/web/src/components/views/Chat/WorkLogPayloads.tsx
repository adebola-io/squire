import { useImageZoom, ZoomImage, zoomImageId } from "@/components/ui/ImageZoom/ImageZoom";
import { blobAttachmentUrl } from "@/platform/desktopClient";
import type { DeviceId } from "@/platform/deviceScope";

import type { ResultAttachment } from "./chatModel";

import classes from "./WorkLog.module.css";

interface ToolAttachmentsProps {
  attachments: ResultAttachment[];
  /** The computer that ran the call, which stores its attachments. */
  device: DeviceId;
}

/** Render image results inline, zooming on a plain click, and other attachments as links. */
export function ToolAttachments(props: ToolAttachmentsProps) {
  const { attachments, device } = props;
  const openZoom = useImageZoom();
  const items = attachments.map((attachment) => {
    const url = blobAttachmentUrl(device, attachment.hash);
    const name = `Attachment ${attachment.index + 1}`;
    if (attachment.mimeType.startsWith("image/")) {
      const id = zoomImageId();
      const onClick = (event: MouseEvent) => {
        if (event.metaKey || event.ctrlKey || event.shiftKey) return;
        event.preventDefault();
        openZoom({ id, src: url, alt: name });
      };
      return (
        <a
          href={url}
          target="_blank"
          rel="noreferrer"
          title={name}
          class={classes.attachment}
          onClick={onClick}
        >
          <ZoomImage id={id} src={url} alt={name} />
        </a>
      );
    }
    return (
      <a href={url} target="_blank" rel="noreferrer" class={classes.attachmentFile}>
        {name} · {attachment.mimeType}
      </a>
    );
  });

  return (
    <section class={classes.io}>
      <h3 class={classes.ioHeading}>Attachments</h3>
      <div class={classes.attachments}>{items}</div>
    </section>
  );
}
