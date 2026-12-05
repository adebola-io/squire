import { Cell, For, If } from "retend";
import type { JSX } from "retend/jsx-runtime";
import { FadeScroll, Icon, Skeleton } from "squire-ui";

import { DevicePicker } from "@/components/ui/Device/DevicePicker";
import { DeviceIcon } from "@/components/ui/DeviceIcon/DeviceIcon";
import { useImageZoom, ZoomImage, zoomImageId } from "@/components/ui/ImageZoom/ImageZoom";
import { LOCAL_DEVICE } from "@/platform/deviceScope";
import { pickFiles, revokeObjectUrl } from "@/platform/host";
import { useChat } from "@/scopes/ChatScope";
import { useDevices } from "@/scopes/DevicesScope";

import { ModelChooser } from "./ModelChooser";

import classes from "./Chat.module.css";
export interface StagedAttachment {
  id: string;
  file: File;
  name: string;
  mimeType: string;
  bytes: number;
  previewUrl: string;
  width?: number;
  height?: number;
}

export function revokeStagedAttachments(items: readonly StagedAttachment[]) {
  for (const item of items) {
    if (item.previewUrl !== "") revokeObjectUrl(item.previewUrl);
  }
}

interface ComposerAttachmentsProps {
  attachments: Cell<StagedAttachment[]>;
  disabled: Cell<boolean>;
  reading: Cell<boolean>;
  uploading: Cell<boolean>;
  onRemove: (attachment: StagedAttachment) => void;
}

const formatBytes = (bytes: number) => {
  if (bytes < 1024) {
    return `${bytes} B`;
  }
  if (bytes < 1024 * 1024) {
    return `${Math.round(bytes / 1024)} KB`;
  }
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
};

/** File extension, falling back to MIME subtype. */
const fileKind = (file: Pick<StagedAttachment, "name" | "mimeType">) => {
  const dot = file.name.lastIndexOf(".");
  const extension = dot > 0 ? file.name.slice(dot + 1) : "";
  if (extension !== "" && extension.length <= 5) {
    return extension.toUpperCase();
  }
  const subtype = file.mimeType.split("/")[1] ?? "file";
  return subtype === "octet-stream" ? "File" : subtype.toUpperCase();
};

/**
 * Preview staged attachments above the composer. Use image or file tiles with remove controls
 * and placeholders while loading. Clicking an image tile zooms it.
 */
export function ComposerAttachments(props: ComposerAttachmentsProps) {
  const { attachments, disabled, reading, uploading, onRemove } = props;
  const openZoom = useImageZoom();
  const uploadItems = Cell.derived(() => {
    return attachments.get().map((file) => {
      const image = file.mimeType.startsWith("image/");
      return {
        key: file.id,
        file,
        image,
        kind: image ? "image" : "file",
        meta: `${fileKind(file)} · ${formatBytes(file.bytes)}`,
        preview: file.previewUrl,
      };
    });
  });
  return (
    <FadeScroll direction="horizontal" class={classes.attachmentShelf}>
      <ul aria-label="Staged attachments" class={classes.attachmentList}>
        {For(
          uploadItems,
          (item) => {
            const label = `Remove ${item.file.name}`;
            // One zoom identity per staged file, so the thumbnail and the viewer share an image.
            const zoomId = zoomImageId();
            const zoom = () => {
              if (item.preview === "") return;
              openZoom({ id: zoomId, src: item.preview, alt: item.file.name });
            };
            return (
              <li data-kind={item.kind} title={item.file.name} class={classes.attachThumb}>
                {If(item.image, {
                  true: () => {
                    return (
                      <button
                        type="button"
                        aria-label={`View ${item.file.name}`}
                        class={[classes.attachPreview, classes.attachZoom]}
                        onClick={zoom}
                      >
                        <ZoomImage id={zoomId} src={item.preview} alt={item.file.name} />
                      </button>
                    );
                  },
                  false: () => {
                    return (
                      <span class={[classes.attachPreview, classes.attachFile]}>
                        <span class={classes.attachFileIcon}>
                          <Icon name="file" aria-hidden="true" />
                        </span>
                        <span class={classes.attachFileText}>
                          <span class={classes.attachFileName}>{item.file.name}</span>
                          <span class={classes.attachFileMeta}>{item.meta}</span>
                        </span>
                      </span>
                    );
                  },
                })}
                {If(uploading, () => (
                  <span
                    role="status"
                    aria-label={`Uploading ${item.file.name}`}
                    class={classes.attachUploading}
                  >
                    <Icon name="spinner" aria-hidden="true" class={classes.spinner} />
                  </span>
                ))}
                <button
                  type="button"
                  disabled={disabled}
                  title={label}
                  aria-label={label}
                  class={classes.attachRemove}
                  onClick={() => onRemove(item.file)}
                >
                  <Icon name="cancel" aria-hidden="true" />
                </button>
              </li>
            );
          },
          { key: "key" },
        )}
        {If(reading, () => {
          return (
            <li
              role="status"
              aria-label="Reading attachments"
              title="Reading attachments"
              class={classes.attachPending}
            >
              <Icon name="spinner" aria-hidden="true" class={classes.spinner} />
            </li>
          );
        })}
      </ul>
    </FadeScroll>
  );
}
interface AttachmentChooserProps {
  disabled: Cell<boolean>;
  onFiles: (files: File[]) => void;
  children?: JSX.Template;
}
export function AttachmentChooser(props: AttachmentChooserProps) {
  const { disabled, onFiles, children } = props;
  const { runOn, selected } = useChat();
  const { choices, multiple, loaded } = useDevices();
  // Until the computers are read the slot holds a bar of its own size, so the row does not open a
  // gap and then close it.
  const devicesPending = Cell.derived(() => !loaded.get());
  // A new chat runs on a computer chosen here; an open one is already on its own.
  const newChat = Cell.derived(() => selected.get() === null && multiple.get());
  // The computer an open conversation from elsewhere runs on, shown where the picker would be.
  const elsewhere = Cell.derived(() => {
    const ref = selected.get();
    if (ref === null || ref.device === LOCAL_DEVICE) return null;
    const choice = choices.get().find((item) => item.id === ref.device);
    return { name: choice?.name ?? "another computer", kind: choice?.kind ?? null };
  });
  const chooseFiles = () => {
    void pickFiles({ multiple: true }).then((files) => {
      if (files.length > 0) onFiles(files);
    });
  };
  return (
    <div class={classes.composerTools}>
      <button
        type="button"
        disabled={disabled}
        title="Attach files"
        aria-label="Attach files"
        class={classes.attachButton}
        onClick={chooseFiles}
      >
        <Icon name="paperclip" aria-hidden="true" />
        <span>Attach</span>
      </button>
      {children}
      <div class={classes.composerDevice}>
        {If(devicesPending, {
          true: () => <Skeleton class={classes.composerDeviceSkeleton} />,
          false: () => (
            <>
              {If(newChat, () => (
                <DevicePicker
                  value={runOn}
                  label="Run on"
                  presence
                  caret
                  caretClass={classes.composerDeviceCaret}
                  nameClass={classes.composerDeviceName}
                  side="top"
                  align="end"
                  class={classes.modelTrigger}
                  onChange={(next) => runOn.set(next)}
                />
              ))}
              {If(elsewhere, (computer) => (
                <span title={`On ${computer.name}`} class={classes.runOnChip}>
                  <DeviceIcon kind={computer.kind} />
                  <span class={[classes.modelName, classes.composerDeviceName]}>
                    {computer.name}
                  </span>
                </span>
              ))}
            </>
          ),
        })}
      </div>
      <ModelChooser />
    </div>
  );
}
