import { Cell, For, If } from "retend";
import { Icon } from "squire-ui";

import { RemoteMark } from "@/components/ui/Device/RemoteMark";
import { ErrorToast } from "@/components/ui/ErrorToast";
import type { DesktopConversation } from "@/platform/desktopEvents";
import type { ConversationRef } from "@/platform/deviceScope";
import { useChat } from "@/scopes/ChatScope";
import type { ConversationRow } from "@/scopes/conversationSync";

import { plainPreview } from "./chatModel";
import { SearchRowActions, SearchRowRename, useSearchRowActions } from "./ChatSearchRowActions";

import classes from "./Chat.module.css";

/** A keyboard move onto a row. Each move is a new object, so returning to a row scrolls again. */
export interface ScrollRequest {
  key: string;
}

interface SearchResultRowProps {
  row: ConversationRow;
  activeId: Cell<string | null>;
  /** Set by keyboard moves; the matching row scrolls itself into view. */
  scrollRequest: Cell<ScrollRequest | null>;
  onActivate: (key: string) => void;
  onOpen: (ref: ConversationRef) => void;
  onUpdated: (key: string, updated: DesktopConversation) => void;
  onDeleted: (key: string) => void;
}

/** Stable result-row ID for `aria-activedescendant`. */
export function searchRowDomId(key: string) {
  return `chat-search-row-${key.replace(/\W+/g, "-")}`;
}

/** Full-text-search markers use control characters excluded from message text. */
const MARK_START = "\u0001";
const MARK_END = "\u0002";

interface TextSegment {
  text: string;
  mark: boolean;
}

/** Split search text into matched and unmatched segments. */
function splitMarked(source: string): TextSegment[] {
  const segments: TextSegment[] = [];
  let cursor = 0;
  for (;;) {
    const start = source.indexOf(MARK_START, cursor);
    if (start === -1) break;
    const end = source.indexOf(MARK_END, start + MARK_START.length);
    if (end === -1) break;
    if (start > cursor) segments.push({ text: source.slice(cursor, start), mark: false });
    segments.push({ text: source.slice(start + MARK_START.length, end), mark: true });
    cursor = end + MARK_END.length;
  }
  if (cursor < source.length || segments.length === 0) {
    segments.push({ text: source.slice(cursor), mark: false });
  }
  return segments;
}

function useSearchRowDisplay(row: ConversationRow) {
  const { conversations } = useChat();
  const live = Cell.derived(() => {
    const fromList = conversations.get().find((item) => item.key === row.key);
    if (fromList === undefined) return row;
    const titleChanged = fromList.conversation.title !== row.conversation.title;
    return {
      ...fromList,
      conversation: {
        ...fromList.conversation,
        titleHighlight: titleChanged ? null : row.conversation.titleHighlight,
        matchExcerpt: row.conversation.matchExcerpt,
      },
    };
  });
  const titleSource = Cell.derived(
    () => live.get().conversation.titleHighlight ?? live.get().conversation.title,
  );
  const excerptSource = Cell.derived(() => {
    const excerpt = live.get().conversation.matchExcerpt;
    if (excerpt !== null && excerpt !== undefined) return excerpt.replace(/\s+/g, " ").trim();
    return plainPreview(live.get().conversation.preview ?? "");
  });
  const title = Cell.derived(() => titleSource.get() || "New Chat");
  const plainTitle = Cell.derived(() => live.get().conversation.title || "New Chat");
  const titleSegments = Cell.derived(() => splitMarked(title.get()));
  const excerptSegments = Cell.derived(() => splitMarked(excerptSource.get()));
  const isRunning = Cell.derived(() => live.get().conversation.executionStatus === "running");
  const showUnread = Cell.derived(() => !isRunning.get() && live.get().conversation.unread);
  return {
    live,
    excerptSource,
    plainTitle,
    titleSegments,
    excerptSegments,
    isRunning,
    showUnread,
  };
}

interface MarkedTextProps {
  segments: Cell<TextSegment[]>;
}

function MarkedText(props: MarkedTextProps) {
  return For(props.segments, (segment) =>
    segment.mark ? <mark class={classes.searchMark}>{segment.text}</mark> : segment.text,
  );
}

export function SearchResultRow(props: SearchResultRowProps) {
  const { row, activeId, scrollRequest, onActivate, onOpen, onUpdated, onDeleted } = props;
  const buttonRef = Cell.source<HTMLButtonElement | null>(null);
  const display = useSearchRowDisplay(row);
  const actions = useSearchRowActions(display.live, onUpdated, onDeleted);
  const isActive = Cell.derived(() => activeId.get() === display.live.get().key);
  const domId = searchRowDomId(row.key);
  const open = () => {
    const current = display.live.get();
    onOpen({ device: current.device, id: current.conversation.id });
  };
  const onContextMenu = (event: MouseEvent) => {
    event.preventDefault();
    actions.menuOpen.set(true);
  };
  scrollRequest.listen((request) => {
    if (request?.key === row.key) buttonRef.peek()?.scrollIntoView({ block: "nearest" });
  });

  return (
    <li
      data-active={isActive}
      data-menu-open={actions.menuOpen}
      class={classes.searchRowItem}
      onMouseEnter={() => onActivate(display.live.get().key)}
      onContextMenu={onContextMenu}
    >
      <ErrorToast error={actions.error} />
      {If(actions.renaming, {
        true: () => (
          <SearchRowRename
            draft={actions.titleDraft}
            excerpt={display.excerptSource}
            pending={actions.renamePending}
            onDraftChange={(value) => actions.titleDraft.set(value)}
            onSave={actions.saveTitle}
            onCancel={actions.cancelRename}
          />
        ),
        false: () => (
          <>
            <button
              ref={buttonRef}
              type="button"
              id={domId}
              role="option"
              aria-selected={isActive}
              class={classes.searchRow}
              onFocus={() => onActivate(display.live.get().key)}
              onClick={open}
            >
              <span title={display.plainTitle} class={classes.searchRowTitle}>
                <span class={classes.searchRowTitleText}>
                  <MarkedText segments={display.titleSegments} />
                </span>
                {If(display.isRunning, () => (
                  <Icon name="spinner" aria-hidden="true" class={classes.historySpinner} />
                ))}
                {If(display.showUnread, () => (
                  <span title="Unread" class={classes.unreadMark}>
                    <span class={classes.srOnly}>Unread</span>
                  </span>
                ))}
                <RemoteMark device={row.device} />
              </span>
              <span title={display.excerptSource} class={classes.searchRowPreview}>
                <MarkedText segments={display.excerptSegments} />
              </span>
            </button>
            <SearchRowActions title={display.plainTitle} actions={actions} />
          </>
        ),
      })}
    </li>
  );
}
