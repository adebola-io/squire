import { Cell, If } from "retend";
import { useIntersectionObserver } from "retend-utils/hooks";

import classes from "./LoadMore.module.css";

interface LoadMoreProps {
  hasMore: Cell<boolean>;
  loading: Cell<boolean>;
  onLoad: () => void;
  /** Button label when idle. */
  label: string;
  /** Button label while loading. */
  loadingLabel: string;
}

/**
 * Load the next page when the sentinel enters view. The button provides a manual loading
 * action.
 */
export function LoadMore(props: LoadMoreProps) {
  const { hasMore, loading, onLoad, label, loadingLabel } = props;
  const sentinel = Cell.source<HTMLElement | null>(null);
  const text = Cell.derived(() => {
    return loading.get() ? loadingLabel : label;
  });

  useIntersectionObserver(sentinel, (entries) => {
    if (entries.some((entry) => entry.isIntersecting)) {
      onLoad();
    }
  });

  return If(hasMore, () => {
    return (
      <div ref={sentinel} aria-busy={loading} class={classes.loadMore}>
        <button
          type="button"
          disabled={loading}
          title={text}
          class={classes.loadMoreButton}
          onClick={onLoad}
        >
          {text}
        </button>
      </div>
    );
  });
}
