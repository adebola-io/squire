/** One source of a merged list: what has been loaded from it, and whether that is all of it. */
export interface MergeSource<T> {
  /** Rows loaded so far, in any order. */
  items: T[];
  /** Whether the source has no further pages to load. */
  exhausted: boolean;
}

export interface MergedRecent<T> {
  /** Rows to show, newest first. */
  visible: T[];
  /** The source whose next page unblocks more rows, or null when every source is exhausted. */
  loadMore: number | null;
}

interface Timed<T> {
  item: T;
  time: number;
}

/**
 * The recency merge rule: show a source's rows only down to the oldest row every other unfinished
 * source has already reached.
 *
 * Merging two lists of different lengths would otherwise show one source's rows underneath the
 * other's newest ones, so a row that belongs above them would be missing until its own page
 * arrived. The cutoff is therefore the newest of the oldest-loaded timestamps among the sources
 * that still have pages: rows at or after it are shown, and `loadMore` names the source that set
 * it, since loading its next page is what moves the cutoff down. A source that still has pages and
 * has loaded nothing yet holds the cutoff at infinity, so nothing is shown until it answers. Once
 * every source is exhausted, every row is shown.
 */
export function mergeRecent<T>(
  sources: readonly MergeSource<T>[],
  at: (item: T) => number,
): MergedRecent<T> {
  // Read each row's time once: `at` may parse a date string.
  const timed = sources.map((source) =>
    source.items.map((item): Timed<T> => ({ item, time: at(item) })),
  );
  let cutoff = Number.NEGATIVE_INFINITY;
  let loadMore: number | null = null;
  timed.forEach((rows, index) => {
    if (sources[index].exhausted) return;
    const oldest = rows.reduce(
      (oldest, row) => Math.min(oldest, row.time),
      Number.POSITIVE_INFINITY,
    );
    if (oldest > cutoff) {
      cutoff = oldest;
      loadMore = index;
    }
  });
  // A stable sort keeps the sources' own order for rows sharing a timestamp.
  const visible = timed
    .flat()
    .filter((row) => row.time >= cutoff)
    .sort((left, right) => right.time - left.time)
    .map((row) => row.item);
  return { visible, loadMore };
}
