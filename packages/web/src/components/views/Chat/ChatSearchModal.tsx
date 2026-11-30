import { Cell, For, If } from "retend";
import { useWindowEventListener } from "retend-utils/hooks";
import { Dialog, Icon } from "squire-ui";

import { LoadingState } from "@/components/ui/LoadingState";
import { listConversations } from "@/platform/desktopClient";
import type { DesktopConversation } from "@/platform/desktopEvents";
import { LOCAL_DEVICE, refKey, type ConversationRef } from "@/platform/deviceScope";
import { searchIndexedConversations } from "@/platform/remoteIndex";
import { useChat } from "@/scopes/ChatScope";
import type { ConversationRow } from "@/scopes/conversationSync";
import { useLayout } from "@/scopes/LayoutScope";
import { useAutoFocus } from "@/utils/hooks";
import { delay } from "@/utils/misc";

import { groupRows } from "./chatModel";
import { SearchResultRow, searchRowDomId, type ScrollRequest } from "./ChatSearchRow";

import classes from "./Chat.module.css";

const SEARCH_DEBOUNCE_MS = 200;
const RECENT_LIMIT = 12;
/** Heading above the results found on the other computers. */
const ELSEWHERE = "On other computers";

interface PaletteRow {
  key: string;
  kind: "heading" | "row";
  label?: string;
  row?: ConversationRow;
}

const localRow = (conversation: DesktopConversation): ConversationRow => ({
  device: LOCAL_DEVICE,
  key: conversation.id,
  conversation,
});

function useSearchPalette(onNavigate: (ref: ConversationRef) => void) {
  const { conversations, clock } = useChat();
  const text = Cell.source("");
  const revision = Cell.source(0);
  const activeId = Cell.source<string | null>(null);
  const inputRef = Cell.source<HTMLInputElement | null>(null);
  const patched = Cell.source<Map<string, DesktopConversation>>(new Map());
  const deleted = Cell.source<Set<string>>(new Set());

  const waitDebounce = async (signal: AbortSignal) => {
    await delay(SEARCH_DEBOUNCE_MS, signal).catch(() => undefined);
    return !signal.aborted;
  };

  // This computer's results. Not keyed on the conversation list: list events arrive continuously
  // while any chat runs, and re-querying on each one restarts the debounce.
  const matches = Cell.derivedAsync(async (get, signal) => {
    const query = get(text).trim();
    get(revision);
    if (query === "") return null;
    if (!(await waitDebounce(signal))) return [];
    return (await listConversations(LOCAL_DEVICE, signal, query)).conversations;
  });

  // Every paired computer, searched through the controller's index. One page, no cursor.
  const elsewhere = Cell.derivedAsync(async (get, signal) => {
    const query = get(text).trim();
    get(revision);
    if (query === "" || !(await waitDebounce(signal))) return [];
    try {
      const page = await searchIndexedConversations(query, signal);
      return page.conversations.map(
        (entry): ConversationRow => ({
          device: entry.device,
          key: refKey({ device: entry.device, id: entry.conversation.id }),
          conversation: entry.conversation,
        }),
      );
    } catch {
      // A search that cannot be answered leaves the local results as they are.
      return [];
    }
  });

  const applyOverrides = (
    list: ConversationRow[],
    updates: Map<string, DesktopConversation>,
    removed: Set<string>,
  ): ConversationRow[] =>
    list.flatMap((entry) => {
      if (removed.has(entry.key)) return [];
      const updated = updates.get(entry.key);
      if (updated === undefined) return [entry];
      const titleChanged = updated.title !== entry.conversation.title;
      return [
        {
          ...entry,
          conversation: {
            ...entry.conversation,
            ...updated,
            titleHighlight: titleChanged ? null : entry.conversation.titleHighlight,
            matchExcerpt: entry.conversation.matchExcerpt,
          },
        },
      ];
    });

  const rows = Cell.derivedAsync(async (get) => {
    const found = await get(matches);
    const updates = get(patched);
    const removed = get(deleted);
    const rawSource: ConversationRow[] =
      found === null ? get(conversations).slice(0, RECENT_LIMIT) : found.map(localRow);
    const source = applyOverrides(rawSource, updates, removed);
    const list: PaletteRow[] = [];
    for (const group of groupRows(source, get(clock))) {
      list.push({ key: `group:${group.key}`, kind: "heading", label: group.label });
      for (const row of group.rows) {
        list.push({ key: row.key, kind: "row", row });
      }
    }
    const remote = applyOverrides(await get(elsewhere), updates, removed);
    if (remote.length > 0) {
      list.push({ key: "group:elsewhere", kind: "heading", label: ELSEWHERE });
      for (const row of remote) list.push({ key: row.key, kind: "row", row });
    }
    return list;
  });

  const items = Cell.derivedAsync(async (get) => {
    return (await get(rows)).flatMap((row) => (row.row === undefined ? [] : [row.row]));
  });

  const scrollRequest = Cell.source<ScrollRequest | null>(null);
  // Reset the active result after new results or search input.
  const onInput = (event: Event) => {
    Cell.batch(() => {
      text.set((event.currentTarget as HTMLInputElement).value);
      activeId.set(null);
    });
  };

  // Handle arrow keys on the container so they work from both the input and result rows,
  // while leaving inline rename inputs untouched.
  const move = async (step: number) => {
    const list = await items.get();
    if (list.length === 0) {
      return;
    }
    const current = list.findIndex((item) => item.key === activeId.get());
    // With nothing highlighted, Down starts at the first result and Up at the last.
    const next =
      current === -1
        ? step > 0
          ? 0
          : list.length - 1
        : (current + step + list.length) % list.length;
    const target = list[next];
    Cell.batch(() => {
      activeId.set(target.key);
      scrollRequest.set({ key: target.key });
    });
  };
  const onKeyDown = (event: KeyboardEvent) => {
    const target = event.target;
    if (target instanceof HTMLInputElement && target !== inputRef.peek()) {
      return;
    }
    if (event.key === "ArrowDown") {
      event.preventDefault();
      void move(1);
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      void move(-1);
    }
  };

  const onRowUpdated = (key: string, updated: DesktopConversation) => {
    const next = new Map(patched.peek());
    next.set(key, updated);
    patched.set(next);
  };

  const onRowDeleted = (key: string) => {
    const next = new Set(deleted.peek());
    next.add(key);
    Cell.batch(() => {
      deleted.set(next);
      if (activeId.peek() === key) activeId.set(null);
    });
  };

  const searching = Cell.derived(() => {
    return text.get().trim() !== "" && matches.pending.get();
  });
  const noResults = Cell.derivedAsync(async (get) => {
    if (get(text).trim() === "") {
      return false;
    }
    if (get(searching)) {
      return false;
    }
    const found = await get(matches);
    const removed = get(deleted);
    const localCount = found ? found.filter((c) => !removed.has(c.id)).length : 0;
    const remoteCount = (await get(elsewhere)).filter((r) => !removed.has(r.key)).length;
    return found !== null && localCount === 0 && remoteCount === 0;
  });
  const isEmpty = Cell.derived(() => text.get() === "");

  const activeDescendant = Cell.derived(() => {
    const key = activeId.get();
    return key === null ? undefined : searchRowDomId(key);
  });
  const submit = (event: SubmitEvent | undefined) => {
    if (!event) return;
    void (async () => {
      const list = await items.get();
      if (list.length === 0) return;
      const highlighted = activeId.get();
      const target = list.find((item) => item.key === highlighted) ?? list[0];
      onNavigate({ device: target.device, id: target.conversation.id });
    })();
  };

  useAutoFocus(inputRef);

  return {
    text,
    matches,
    rows,
    activeId,
    activeDescendant,
    scrollRequest,
    inputRef,
    onInput,
    onKeyDown,
    submit,
    onRowUpdated,
    onRowDeleted,
    noResults,
    searching,
    isEmpty,
    retry: () => revision.set(revision.get() + 1),
    clear: () => {
      Cell.batch(() => {
        text.set("");
        activeId.set(null);
      });
    },
  };
}

interface SearchPaletteProps {
  onNavigate: (ref: ConversationRef) => void;
}

/** The app's one chat search palette, opened from the sidebar or with Cmd/Ctrl+K. */
export function ChatSearch() {
  const { select, pendingDelete } = useChat();
  const { searchOpen } = useLayout();
  const setOpen = (open: boolean) => searchOpen.set(open);
  const navigate = (ref: ConversationRef) => {
    select(ref);
    setOpen(false);
  };
  useWindowEventListener("keydown", (event) => {
    const isShortcut = (event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k";
    // The delete confirmation sits above the palette; leave it in charge while it is open.
    if (!isShortcut || pendingDelete.peek() !== null) return;
    // Cmd/Ctrl+K would otherwise focus the browser's address or search bar.
    event.preventDefault();
    setOpen(!searchOpen.peek());
  });

  return (
    <Dialog id="chat-search" open={searchOpen} onOpenChange={setOpen}>
      <Dialog.Content size="medium" ariaLabel="Search chats" class={classes.searchDialog}>
        {If(searchOpen, () => (
          <SearchPalette onNavigate={navigate} />
        ))}
      </Dialog.Content>
    </Dialog>
  );
}

function SearchPalette(props: SearchPaletteProps) {
  const { onNavigate } = props;
  const palette = useSearchPalette(onNavigate);
  return (
    <div class={classes.searchPalette} onKeyDown={palette.onKeyDown}>
      <form
        role="search"
        aria-label="Search chats by title or message"
        class={classes.searchField}
        onSubmit--prevent={palette.submit}
      >
        <Icon name="search" aria-hidden="true" />
        <input
          ref={palette.inputRef}
          type="search"
          role="combobox"
          aria-expanded="true"
          aria-controls="chat-search-results"
          aria-activedescendant={palette.activeDescendant}
          aria-label="Search chats by title or message"
          placeholder="Search by title or message…"
          value={palette.text}
          onInput={palette.onInput}
        />
        <button
          type="button"
          title="Clear search"
          disabled={palette.isEmpty}
          class={classes.searchClear}
          onClick={palette.clear}
        >
          <Icon name="cancel" aria-hidden="true" />
        </button>
      </form>
      <ul
        id="chat-search-results"
        role="listbox"
        aria-label="Matching chats"
        aria-busy={palette.searching}
        class={classes.searchResults}
      >
        {If(palette.searching, () => (
          <li class={classes.searchLoading}>
            <LoadingState region label="Searching chats…" />
          </li>
        ))}
        {If(palette.matches.error, (error) => (
          <li role="alert" class={classes.searchEmpty}>
            {error.message}
            <button type="button" onClick={palette.retry}>
              Retry
            </button>
          </li>
        ))}
        {For(
          palette.rows,
          (row) => {
            if (row.kind === "heading") {
              return (
                <li aria-hidden="true" class={classes.searchGroupLabel}>
                  {row.label}
                </li>
              );
            }
            return (
              <SearchResultRow
                row={row.row!}
                activeId={palette.activeId}
                scrollRequest={palette.scrollRequest}
                onActivate={(key) => palette.activeId.set(key)}
                onOpen={onNavigate}
                onUpdated={palette.onRowUpdated}
                onDeleted={palette.onRowDeleted}
              />
            );
          },
          { key: "key" },
        )}
        {If(palette.noResults, () => (
          <li class={classes.searchEmpty}>No chats match this search.</li>
        ))}
      </ul>
    </div>
  );
}
