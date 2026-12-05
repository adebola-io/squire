import { Textarea } from "innate-ui";
import { Cell, If, Switch, onSetup, type SourceCell } from "retend";
import { useWindowEventListener } from "retend-utils/hooks";
import { Icon } from "squire-ui";

import { BrowserResource } from "@/components/browser/BrowserResource";
import { ErrorToast } from "@/components/ui/ErrorToast";
import type { AttachmentInput } from "@/platform/desktopClient";
import { LOCAL_DEVICE } from "@/platform/deviceScope";
import {
  blobToBase64,
  createObjectUrl,
  decodeImageSize,
  isFocused,
  readStorageItem,
  writeStorageItem,
} from "@/platform/host";
import { useDevicePresence } from "@/scopes/BrowserPresenceScope";
import { useChat } from "@/scopes/ChatScope";
import { useLayout } from "@/scopes/LayoutScope";
import { errorMessage } from "@/utils/misc";

import { BackgroundJobs } from "./BackgroundJobs";
import {
  AttachmentChooser,
  ComposerAttachments,
  revokeStagedAttachments,
  type StagedAttachment,
} from "./ComposerAttachments";

import classes from "./Chat.module.css";

/** Session-storage prefix for a conversation's unsent draft. */
const DRAFT_PREFIX = "chat-draft:";
const EDITABLE_SELECTOR = "input, textarea, select, [contenteditable]";

interface PendingSend {
  key: string;
  draftKey: string;
  draft: string;
  attachments: StagedAttachment[];
}

/**
 * Extract dragged text from the first URI, image/link target, or plain-text payload, in that
 * order.
 */
const droppedText = (transfer: DataTransfer): string | null => {
  const uriEntry = transfer
    .getData("text/uri-list")
    .split("\n")
    .map((line) => line.trim())
    .find((line) => line !== "" && !line.startsWith("#"));
  const markup = transfer.getData("text/html").match(/<(img|a)[^>]+?(?:src|href)="([^"]+)"/i);
  return uriEntry ?? markup?.[2] ?? (transfer.getData("text/plain").trim() || null);
};

/** Composer draft, attachment, keyboard and drag/drop state. */
function useComposerForm() {
  const {
    send,
    stop,
    startNew,
    busy,
    sending,
    snapshot,
    error,
    selected,
    selectedKey,
    switching,
    unreachable,
    acceptedMessageKey,
    paneMode,
    paneFocused,
    registerPaneDragHandlers,
  } = useChat();
  const { isMobile } = useLayout();
  // Conversation the composer is drafting for. Drafts are stored per conversation, so switching
  // chats shows that conversation's own text instead of copying one draft between them.
  const owner = Cell.derived(() => selectedKey.get() ?? "new");
  const drafts = new Map<string, SourceCell<string>>();
  const draftFor = (key: string) => {
    let cell = drafts.get(key);
    if (cell === undefined) {
      cell = Cell.source(readStorageItem("session", DRAFT_PREFIX + key) ?? "");
      // Persist every change so a reload restores each draft to its own conversation.
      cell.listen((text) =>
        writeStorageItem("session", DRAFT_PREFIX + key, text === "" ? null : text),
      );
      drafts.set(key, cell);
    }
    return cell;
  };
  const draft = Cell.derived(() => draftFor(owner.get()).get());
  const setDraft = (text: string) => draftFor(owner.get()).set(text);
  const attachments = Cell.source<StagedAttachment[]>([]);
  // Encode staged files to base64 only at send time so previewing does not
  // duplicate large images in memory as data URIs.
  const encodeAttachments = Cell.task(
    async (items: StagedAttachment[]): Promise<AttachmentInput[]> =>
      Promise.all(
        items.map(async (item): Promise<AttachmentInput> => {
          const data = await blobToBase64(item.file).catch(() => {
            throw new Error(`Could not read ${item.name}`);
          });
          return {
            name: item.name,
            mimeType: item.mimeType,
            data,
            ...(item.width !== undefined ? { width: item.width } : {}),
            ...(item.height !== undefined ? { height: item.height } : {}),
          };
        }),
      ),
  );
  const encodeError = Cell.derived(() => {
    const cause = encodeAttachments.error.get();
    return cause === null ? null : errorMessage(cause, "Could not read attachment.");
  });
  // Error for a drop without files or usable text.
  const dropError = Cell.source<string | null>(null);
  // Attachments belong to the composer, not to a conversation, so leave them behind.
  selectedKey.listen(() => {
    revokeStagedAttachments(attachments.peek());
    Cell.batch(() => {
      attachments.set([]);
      encodeAttachments.error.set(null);
      dropError.set(null);
    });
  });
  onSetup(() => () => revokeStagedAttachments(attachments.peek()));

  // The last failed submission, put back in the composer. Retrying it unchanged reuses its
  // clientMessageId, so a message the server already stored is returned instead of duplicated.
  let failedSend: PendingSend | null = null;

  const restoreFailedSend = (record: PendingSend) => {
    const draftCell = draftFor(record.draftKey);
    const typed = draftCell.peek();
    Cell.batch(() => {
      // Keep anything typed during the send after the failed text instead of replacing it.
      draftCell.set(
        typed === "" ? record.draft : record.draft === "" ? typed : `${record.draft}\n\n${typed}`,
      );
      if (owner.peek() === record.draftKey) {
        const staged = attachments.peek();
        attachments.set(
          staged.length === 0 ? record.attachments : [...record.attachments, ...staged],
        );
      } else {
        revokeStagedAttachments(record.attachments);
      }
    });
    // Only an unchanged retry matches in `submit`, so a merged draft gets a fresh key.
    failedSend = record;
  };
  // A request can fail after the server stored its message. When that message's event arrives,
  // the restored copy is a duplicate: take it back out unless the user has changed it.
  acceptedMessageKey.listen((key) => {
    const record = failedSend;
    if (record === null || key !== record.key) return;
    failedSend = null;
    const draftCell = draftFor(record.draftKey);
    Cell.batch(() => {
      if (draftCell.peek() === record.draft) draftCell.set("");
      if (attachments.peek() === record.attachments) {
        revokeStagedAttachments(record.attachments);
        attachments.set([]);
      }
    });
  });

  const upload = Cell.task(async (files: File[]) => {
    const conversation = selectedKey.get();
    const existing = attachments.get();
    const size = files.reduce((total, file) => total + file.size, 0);
    const existingSize = existing.reduce((total, file) => total + file.bytes, 0);
    if (
      existing.length + files.length > 16 ||
      files.some((file) => file.size > 16 * 1024 * 1024) ||
      size + existingSize > 32 * 1024 * 1024
    ) {
      throw new Error("Attach up to 16 files, 16 MiB per file and 32 MiB total.");
    }
    const loaded = await Promise.all(
      files.map(async (file): Promise<StagedAttachment> => {
        const mimeType = file.type || "application/octet-stream";
        const dimensions = await decodeImageSize(file);
        const previewUrl = mimeType.startsWith("image/") ? createObjectUrl(file) : "";
        return {
          id: crypto.randomUUID(),
          file,
          name: file.name,
          mimeType,
          bytes: file.size,
          previewUrl,
          ...dimensions,
        };
      }),
    );
    if (selectedKey.get() === conversation) attachments.set([...existing, ...loaded]);
    else revokeStagedAttachments(loaded);
  });

  const hasDraft = Cell.derived(() => draft.get().trim() !== "" || attachments.get().length > 0);
  const placeholder = Cell.derived(() =>
    selected.get() === null ? "How can I help you today?" : "Reply to Squire…",
  );
  // A route can select the next chat before its snapshot arrives. Keep typing available,
  // but don't send using the previous conversation's model or show its execution controls.
  const conversationReady = Cell.derived(() => selected.get() === null || !switching.get());
  // While switching chats the snapshot is still the previous chat's; wait for the new one.
  const readOnlyAcp = Cell.derived(
    () => conversationReady.get() && snapshot.get()?.conversation.acpContinuable === false,
  );
  // A conversation whose computer is off or whose ACP session cannot be resumed cannot take a message.
  const disabled = Cell.derived(
    () =>
      busy.get() ||
      upload.pending.get() ||
      !conversationReady.get() ||
      unreachable.get() ||
      readOnlyAcp.get(),
  );
  const inputRef = Cell.source<HTMLTextAreaElement | null>(null);
  const isRunning = Cell.derived(() => {
    if (!conversationReady.get()) return false;
    const current = snapshot.get();
    return (
      current?.conversation.executionStatus === "running" ||
      current?.live?.kind === "compacting" ||
      (busy.get() && current?.live?.kind === "thinking")
    );
  });
  // Show Stop during execution when the draft is empty; otherwise show Send to queue a
  // follow-up. Also allow Stop while a send waits for compaction.
  const showsStop = Cell.derived(() =>
    !conversationReady.get()
      ? false
      : sending.get() && selected.get() !== null
        ? true
        : isRunning.get() && (busy.get() || !hasDraft.get()),
  );
  // The first home-screen send has no conversation to stop. Keep Send visible and disabled
  // until it completes.
  const sendingFirst = Cell.derived(() => sending.get() && selected.get() === null);
  // Encoding is the only upload step the composer waits on; the send itself shows as a bubble.
  const uploading = encodeAttachments.pending;

  const submit = async (event: SubmitEvent | undefined) => {
    if (!event) return;
    const submittedKey = owner.get();
    const submittedDraft = draft.get();
    const text = submittedDraft.trim();
    const submittedAttachments = attachments.get();
    if (text === "" && submittedAttachments.length === 0) return;
    // Ignore Enter while a send is pending so the current draft is not lost. Encoding counts as
    // pending too: a second run would supersede the first, which then resolves with the previous
    // message's attachments and no error.
    if (
      upload.pending.get() ||
      encodeAttachments.pending.get() ||
      busy.get() ||
      (selected.get() !== null && switching.get())
    ) {
      return;
    }
    const reuse =
      failedSend !== null &&
      failedSend.draftKey === submittedKey &&
      failedSend.draft === submittedDraft &&
      failedSend.attachments === submittedAttachments;
    const record: PendingSend = {
      key: reuse ? failedSend!.key : crypto.randomUUID(),
      draftKey: submittedKey,
      draft: submittedDraft,
      attachments: submittedAttachments,
    };

    let wireAttachments: AttachmentInput[] = [];
    if (submittedAttachments.length > 0) {
      const encoded = await encodeAttachments.runWith(submittedAttachments);
      if (encodeAttachments.error.peek() !== null || encoded == null) return;
      wireAttachments = encoded;
    }
    failedSend = null;

    // The optimistic bubble shows the message now, so the composer is free for the next one.
    Cell.batch(() => {
      draftFor(record.draftKey).set("");
      if (attachments.peek() === submittedAttachments) attachments.set([]);
    });

    const { sent, settled } = await send({
      text,
      attachments: wireAttachments,
      clientMessageId: record.key,
      previews: submittedAttachments,
    });
    if (!sent) {
      restoreFailedSend(record);
      return;
    }
    // The bubble shows these blob URLs until the server's copy replaces it.
    await settled;
    revokeStagedAttachments(submittedAttachments);
  };

  const trackDraft = (event: Event) => setDraft((event.currentTarget as HTMLTextAreaElement).value);
  const sendOnEnter = (event: KeyboardEvent) => {
    if (event.key !== "Enter" || event.shiftKey || event.isComposing) return;
    // Desktop Enter sends, while a phone keeps the textarea's newline. A held Cmd or Ctrl sends on
    // both, so a hardware keyboard on a phone can submit the same way it does elsewhere.
    if (isMobile.get() && !event.metaKey && !event.ctrlKey) return;
    event.preventDefault();
    (event.currentTarget as HTMLTextAreaElement).form?.requestSubmit();
  };
  const removeAttachment = (attachment: StagedAttachment) => {
    revokeStagedAttachments([attachment]);
    attachments.set(attachments.get().filter((candidate) => candidate.id !== attachment.id));
  };

  const uploadOwner = Cell.source<string | null>(null);
  const onFiles = (files: File[]) => {
    if (files.length === 0 || upload.pending.get()) return;
    Cell.batch(() => {
      dropError.set(null);
      uploadOwner.set(selectedKey.get());
    });
    void upload.runWith(files);
  };
  const attachError = Cell.derived(() => {
    const message = uploadOwner.get() === selectedKey.get() ? upload.error.get()?.message : null;
    return message ?? encodeError.get() ?? dropError.get();
  });

  // Track nested drag events to prevent the drop highlight from flickering over child elements.
  const dragging = Cell.source(false);
  let dragDepth = 0;
  // Accept HTML and URI drag types because browsers may represent dragged images without file payloads.
  const looksDroppable = (event: DragEvent) => {
    const types = event.dataTransfer?.types;
    return (
      !types?.length ||
      ["Files", "text/uri-list", "text/html", "text/plain"].some((f) =>
        Array.prototype.includes.call(types, f),
      )
    );
  };
  const handleDragOver = (event: DragEvent) => {
    if (event.defaultPrevented || !looksDroppable(event)) return;
    event.preventDefault();
    if (event.type === "dragenter") {
      dragDepth += 1;
      dragging.set(true);
    } else if (event.dataTransfer !== null) {
      event.dataTransfer.dropEffect = "copy";
    }
  };
  const handleDragLeave = (event: DragEvent) => {
    if (event.relatedTarget === null) {
      dragDepth = 0;
      dragging.set(false);
    } else if (dragDepth > 0 && --dragDepth === 0) {
      dragging.set(false);
    }
  };
  // Text that arrives with nothing else focused belongs in the composer, however it arrives: a
  // typed character, a paste, a dropped link or a soft-keyboard insertion. Append it to the draft
  // and put the caret after it, so the home screen behaves like one field.
  const appendToDraft = (text: string) => {
    dropError.set(null);
    const current = draft.get();
    setDraft(current === "" ? text : `${current.replace(/\s+$/, "")}\n${text}`);
    const input = inputRef.get();
    if (input !== null) {
      input.focus();
      input.setSelectionRange(input.value.length, input.value.length);
    }
  };
  // Hand text to the composer only when no field or dialog owns it already.
  const claimForComposer = (target: EventTarget | null) => {
    if (!paneFocused.peek()) return null;
    if (target instanceof Element && target.closest(`${EDITABLE_SELECTOR}, [role="dialog"]`))
      return null;
    const input = inputRef.get();
    return input === null || isFocused(input) ? null : input;
  };
  const handleDrop = (event: DragEvent) => {
    if (event.defaultPrevented) return;
    dragDepth = 0;
    dragging.set(false);
    const transfer = event.dataTransfer;
    if (transfer === null) return;
    const files = transfer.files.length
      ? Array.from(transfer.files)
      : Array.from(transfer.items ?? [])
          .filter((item) => item.kind === "file")
          .map((item) => item.getAsFile())
          .filter((file): file is File => file !== null);
    if (files.length > 0) {
      event.preventDefault();
      onFiles(files);
      return;
    }
    if (event.target instanceof Element && event.target.closest(EDITABLE_SELECTOR)) return;
    const text = droppedText(transfer);
    if (text === null) {
      if (Array.prototype.includes.call(transfer.types ?? [], "Files")) {
        event.preventDefault();
        dropError.set("That drop didn't contain any files to attach.");
      }
      return;
    }
    event.preventDefault();
    appendToDraft(text);
  };
  const onWindowDragOver = (event: DragEvent) => {
    if (paneMode.peek() !== "split") handleDragOver(event);
  };
  const onWindowDragLeave = (event: DragEvent) => {
    if (paneMode.peek() !== "split") handleDragLeave(event);
  };
  const onWindowDrop = (event: DragEvent) => {
    if (paneMode.peek() !== "split") handleDrop(event);
  };
  const onPaste = (event: ClipboardEvent) => {
    const files = event.clipboardData?.files;
    if (!files?.length) return;
    if (event.clipboardData?.getData("text/plain") === "") event.preventDefault();
    onFiles(Array.from(files));
  };
  const onWindowKeyDown = (event: KeyboardEvent) => {
    if (event.defaultPrevented || event.isComposing) return;
    const isAltGr = event.getModifierState("AltGraph");
    if (event.metaKey || (!isAltGr && (event.ctrlKey || event.altKey)) || event.key.length !== 1)
      return;
    claimForComposer(event.target)?.focus();
  };
  const onWindowPaste = (event: ClipboardEvent) => {
    if (event.defaultPrevented || claimForComposer(event.target) === null) return;
    const data = event.clipboardData;
    if (data === null) return;
    const files = Array.from(data.files);
    if (files.length > 0) {
      event.preventDefault();
      inputRef.get()?.focus();
      onFiles(files);
      return;
    }
    const text = data.getData("text/plain");
    if (text === "") return;
    event.preventDefault();
    appendToDraft(text);
  };
  const onWindowBeforeInput = (event: InputEvent) => {
    if (
      event.defaultPrevented ||
      claimForComposer(event.target) === null ||
      (event.inputType !== "insertText" && event.inputType !== "insertCompositionText") ||
      !event.data
    )
      return;
    event.preventDefault();
    appendToDraft(event.data);
  };

  onSetup(() =>
    registerPaneDragHandlers({
      onDragEnter: handleDragOver,
      onDragOver: handleDragOver,
      onDragLeave: handleDragLeave,
      onDrop: handleDrop,
    }),
  );

  useWindowEventListener("dragenter", onWindowDragOver);
  useWindowEventListener("dragover", onWindowDragOver);
  useWindowEventListener("dragleave", onWindowDragLeave);
  useWindowEventListener("drop", onWindowDrop);
  useWindowEventListener("keydown", onWindowKeyDown);
  useWindowEventListener("paste", onWindowPaste);
  useWindowEventListener("beforeinput", onWindowBeforeInput);

  return {
    stop,
    startNew,
    busy,
    error,
    draft,
    submit,
    trackDraft,
    sendOnEnter,
    attachments,
    removeAttachment,
    upload,
    disabled,
    readOnlyAcp,
    inputRef,
    showsStop,
    sendingFirst,
    uploading,
    onFiles,
    dragging,
    onPaste,
    attachError,
    placeholder,
    paneFocused,
  };
}

interface ComposerSendProps {
  form: ReturnType<typeof useComposerForm>;
}

type SendState = "stop" | "sending" | "idle";

/**
 * One slot decides the ring and the glyph together. The slot stays mounted and carries the state,
 * so the loader is drawn by the control it belongs to and cannot outlive it; only the button swaps
 * inside.
 */
function ComposerSend(props: ComposerSendProps) {
  const { form } = props;
  const state = Cell.derived((): SendState => {
    if (form.showsStop.get()) return "stop";
    return form.sendingFirst.get() ? "sending" : "idle";
  });
  return (
    <span data-send-state={state} class={classes.composerSend}>
      {Switch(state, {
        stop: () => (
          <button type="button" title="Stop" class={classes.sendButton} onClick={form.stop}>
            <Icon name="stop" aria-hidden="true" />
          </button>
        ),
        sending: () => (
          <button type="submit" disabled title="Sending…" class={classes.sendButton}>
            <Icon name="arrow" aria-hidden="true" />
          </button>
        ),
        idle: () => (
          <button type="submit" disabled={form.disabled} title="Send" class={classes.sendButton}>
            <Icon name="arrow" aria-hidden="true" />
          </button>
        ),
      })}
    </span>
  );
}

/**
 * One composer remains mounted across the home introduction and conversations. Its per-chat
 * drafts, attachments, input node and event listeners survive transcript changes.
 */
export function Composer() {
  const { selected, selectedDevice } = useChat();
  const { presence, watch } = useDevicePresence();
  const openBrowserKey = Cell.source<string | null>(null);
  const browserDevice = Cell.derived(() => selected.get()?.device ?? LOCAL_DEVICE);
  const selectedBrowserId = Cell.derived(() => {
    const ref = selected.get();
    if (ref === null) return null;
    if (openBrowserKey.get() === `${ref.device}/${ref.id}`) return ref.id;
    const known = presence.get().get(ref.device);
    return known?.conversations.includes(ref.id) ? ref.id : null;
  });
  const form = useComposerForm();
  const handleBrowserOpenChange = (id: string, open: boolean) => {
    const key = `${browserDevice.peek()}/${id}`;
    if (open) openBrowserKey.set(key);
    else if (openBrowserKey.peek() === key) openBrowserKey.set(null);
  };
  // The open conversation's computer is followed while it is open.
  onSetup(() =>
    watch(
      Cell.derived(() => {
        const device = selectedDevice.get();
        return device === null ? [] : [device];
      }),
    ),
  );
  return (
    <form
      data-dragging={form.dragging}
      aria-busy={form.busy}
      class={classes.composer}
      onPaste={form.onPaste}
      onSubmit--prevent={form.submit}
    >
      <ErrorToast error={form.error} />
      <ErrorToast error={form.attachError} />
      {If(form.readOnlyAcp, () => (
        <div role="status" class={classes.acpReadOnly}>
          <span>This agent session ended and cannot be resumed.</span>
          <button type="button" class={classes.acpNewChatButton} onClick={form.startNew}>
            New chat
          </button>
        </div>
      ))}
      {/* Attachments sit above the field; the job and browser marks float above the composer. */}
      <ComposerAttachments
        attachments={form.attachments}
        disabled={form.disabled}
        reading={form.upload.pending}
        uploading={form.uploading}
        onRemove={form.removeAttachment}
      />
      <div class={classes.composerIndicators}>
        <BackgroundJobs />
        <div class={classes.composerResource}>
          {If(selectedBrowserId, (id) => (
            <BrowserResource
              kind="conversation"
              id={id}
              device={browserDevice}
              onOpenChange={(open) => handleBrowserOpenChange(id, open)}
            />
          ))}
        </div>
      </div>
      <div class={classes.composerField}>
        <Textarea
          ref={form.inputRef}
          name="message"
          value={form.draft}
          rows={1}
          placeholder={form.placeholder}
          aria-label="Message Squire"
          autoFocus={form.paneFocused.peek()}
          class={classes.composerInput}
          onInput={form.trackDraft}
          onKeyDown={form.sendOnEnter}
        />
        <ComposerSend form={form} />
      </div>
      <AttachmentChooser disabled={form.disabled} onFiles={form.onFiles} />
    </form>
  );
}
