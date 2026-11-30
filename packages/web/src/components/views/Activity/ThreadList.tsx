import { Cell, For, If } from "retend";
import { useDocumentVisibility } from "retend-utils/hooks";
import { useRouteQuery } from "retend/router";

import { ConfirmDeleteDialog } from "@/components/ui/ConfirmDeleteDialog/ConfirmDeleteDialog";
import { deleteConnectionThread } from "@/platform/desktopClient";
import { LOCAL_DEVICE } from "@/platform/deviceScope";
import { refreshIndex } from "@/platform/remoteIndex";
import { threadKey, useActivity, type Thread } from "@/scopes/ActivityScope";
import { useDevicePresence } from "@/scopes/BrowserPresenceScope";
import { useVisibleClock } from "@/utils/hooks";
import { errorMessage } from "@/utils/misc";

import { ThreadsOverview } from "./ThreadsOverview";

import classes from "./Activity.module.css";

/** A single ordered prefix of the history; refetching it preserves every row. */
function useConnectionThreads() {
  const { threads, loadMore, refresh } = useActivity();
  const routeQuery = useRouteQuery();
  const documentIsVisible = useDocumentVisibility();
  const liveTime = useVisibleClock(1_000);
  const { presence } = useDevicePresence();
  // Thread IDs are only unique on their own computer, so counts are keyed like rows.
  const browserCounts = Cell.derived(
    () =>
      new Map(
        [...presence.get()].flatMap(([device, known]) =>
          known.threads.map(({ id, count }): [string, number] => [`${device}/${id}`, count]),
        ),
      ),
  );
  const deleted = Cell.source(new Set<string>());
  const deleteTarget = Cell.source<Thread | null>(null);
  const expanded = new Set<string>();
  const frozenOrder = Cell.source<string[] | null>(null);
  const deleteOpen = Cell.derived(() => deleteTarget.get() !== null);
  // Use the shared reactive clock; compare deadlines against monotonic time.
  const clock = Cell.derived(() => {
    liveTime.get();
    return performance.now();
  });

  const rows = Cell.derivedAsync(async (get) => {
    const page = await get(threads);
    const removed = get(deleted);
    const order = get(frozenOrder);
    const visible = page.threads.filter((thread) => !removed.has(threadKey(thread)));
    if (order === null) return visible;
    const positions = new Map(order.map((key, index) => [key, index]));
    return visible.sort(
      (a, b) =>
        (positions.get(threadKey(a)) ?? order.length) -
        (positions.get(threadKey(b)) ?? order.length),
    );
  });
  const setExpanded = async (key: string, open: boolean) => {
    if (open) {
      if (expanded.size === 0) frozenOrder.set((await rows.get()).map(threadKey));
      expanded.add(key);
    } else {
      expanded.delete(key);
      if (expanded.size === 0) frozenOrder.set(null);
    }
  };
  const more = Cell.derivedAsync(async (get) => (await get(threads)).loadMore);
  const hasMore = Cell.derivedAsync(async (get) => (await get(more)) !== null);
  const loading = threads.pending;
  const error = Cell.derived(() => {
    const cause = threads.error.get();
    return cause === null ? null : errorMessage(cause);
  });
  const showMore = async () => {
    if (loading.get()) return;
    try {
      const source = await more.get();
      if (source !== null) loadMore(source);
    } catch {
      // The list could not be read; its error is shown beside this button.
    }
  };

  // Revalidate when returning to the app, in case activity events were missed.
  documentIsVisible.listen((visible) => {
    if (visible === "visible") refresh();
  });

  const deletion = Cell.task(async (target: Thread) => {
    await deleteConnectionThread(target.device, target.id);
    await setExpanded(threadKey(target), false);
    deleted.set(new Set([...deleted.get(), threadKey(target)]));
    // Another computer's thread leaves the index when its computer is next read: read it now.
    if (target.device !== LOCAL_DEVICE) void refreshIndex(target.device).catch(() => {});
    refresh();
    deleteTarget.set(null);
    if (routeQuery.get("entry").get() === target.id) {
      void routeQuery.delete("entry", "device");
    }
  });
  const deleteBusy = deletion.pending;
  const deleteError = Cell.derived(() => {
    const cause = deletion.error.get();
    return cause === null ? null : errorMessage(cause);
  });
  const requestDelete = (thread: Thread) => {
    deletion.error.set(null);
    deleteTarget.set(thread);
  };
  const cancelDelete = () => {
    if (!deleteBusy.get()) deleteTarget.set(null);
  };
  const confirmDelete = async () => {
    const target = deleteTarget.get();
    if (target === null || deleteBusy.get()) return;
    await deletion.runWith(target);
  };

  return {
    rows,
    clock,
    browserCounts,
    hasMore,
    loading,
    error,
    showMore,
    requestDelete,
    setExpanded,
    deleteTarget,
    deleteOpen,
    deleteBusy,
    deleteError,
    cancelDelete,
    confirmDelete,
  };
}

export function ThreadList() {
  const state = useConnectionThreads();
  const handleDeleteOpenChange = (next: boolean) => {
    if (!next) state.cancelDelete();
  };
  const handleConfirmDelete = () => void state.confirmDelete();
  return (
    <>
      <ul aria-label="External agent threads" aria-busy={state.loading} class={classes.threadList}>
        {For(
          state.rows,
          (item) => {
            const key = threadKey(item);
            const thread = Cell.derivedAsync(async (get) => {
              const rows = await get(state.rows);
              return rows.find((entry) => threadKey(entry) === key) ?? item;
            });
            return (
              <ThreadsOverview
                thread={thread}
                clock={state.clock}
                browserCounts={state.browserCounts}
                onDeleteRequest={state.requestDelete}
                onExpandedChange={(open) => state.setExpanded(key, open)}
              />
            );
          },
          { key: threadKey },
        )}
        {If(state.hasMore, () => (
          <li class={classes.seeOlder}>
            <button
              type="button"
              disabled={state.loading}
              class={classes.olderLink}
              onClick={state.showMore}
            >
              {If(state.loading, { true: () => "Loading…", false: () => "Show more" })}
            </button>
            {If(state.error, (message) => (
              <p role="alert" title={message}>
                {message}
              </p>
            ))}
          </li>
        ))}
      </ul>
      {If(state.deleteTarget, (target) => (
        <ConfirmDeleteDialog
          id="delete-connection-thread"
          open={state.deleteOpen}
          title="Delete thread?"
          message={`“${target.title}” and its recorded tool calls will be permanently removed.`}
          busy={state.deleteBusy}
          error={state.deleteError}
          onOpenChange={handleDeleteOpenChange}
          onCancel={state.cancelDelete}
          onConfirm={handleConfirmDelete}
        />
      ))}
    </>
  );
}
