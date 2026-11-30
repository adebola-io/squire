import type { JSX } from "retend/jsx-runtime";

import classes from "./Account.module.css";

/** Semantic status tone, also expressed by the status text. */
export type Tone = "idle" | "pending" | "success" | "error";

interface AccountBlockProps {
  tone: Tone;
  headline: JSX.Children;
  /** Plain-text headline used as the truncated-content tooltip. */
  title: JSX.ValueOrCellOrPromise<string>;
  detail: JSX.Children;
  actions: JSX.Children;
  busy?: JSX.ValueOrCellOrPromise<boolean>;
}

/** Account connection status and actions. */
export function AccountBlock(props: AccountBlockProps) {
  const { tone, headline, title, detail, actions, busy = false } = props;
  return (
    <div aria-busy={busy} class={classes.block}>
      <h2 title={title} class={classes.headline}>
        {headline}
      </h2>
      <div class={classes.detail}>
        <span aria-hidden="true" class={classes.dotLine}>
          <span data-tone={tone} class={classes.dot} />
        </span>
        <p class={classes.detailText}>{detail}</p>
      </div>
      <div class={classes.actions}>{actions}</div>
    </div>
  );
}
