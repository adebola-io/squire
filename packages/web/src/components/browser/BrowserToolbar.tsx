import { Menu } from "innate-ui";
import { Cell, For, If } from "retend";
import { Button, Icon } from "squire-ui";

import { OptionsMenuContent, OptionsMenuItem, OptionsMenuLabel } from "@/components/ui/OptionsMenu";

import { BrowserViewportIcon } from "./BrowserChromeControls";
import { BrowserBackIcon, BrowserForwardIcon } from "./BrowserChromeIcons";
import type { useBrowserViewer } from "./useBrowserViewer";

import classes from "./Browser.module.css";

interface Props {
  view: ReturnType<typeof useBrowserViewer>;
}

export function BrowserToolbar(props: Props) {
  const { view } = props;
  const { tab, cannotInput, send } = view;
  const url = Cell.derived(() => tab.get()?.url ?? "");
  const address = Cell.derived(() => {
    const value = url.get();
    try {
      const page = new URL(value);
      return page.protocol === "http:" || page.protocol === "https:"
        ? page.host + page.pathname + page.search + page.hash
        : value;
    } catch {
      return value || "No live tab";
    }
  });
  const secure = Cell.derived(() => url.get().startsWith("https://"));

  return (
    <div class={classes.toolbar}>
      <Button
        variant="ghost"
        type="button"
        title="Back"
        aria-label="Back"
        disabled={cannotInput}
        class={classes.iconButton}
        onClick={() => send({ type: "back" })}
      >
        <BrowserBackIcon />
      </Button>
      <Button
        variant="ghost"
        type="button"
        title="Forward"
        aria-label="Forward"
        disabled={cannotInput}
        class={classes.iconButton}
        onClick={() => send({ type: "forward" })}
      >
        <BrowserForwardIcon />
      </Button>
      <Button
        variant="ghost"
        type="button"
        title="Reload"
        aria-label="Reload"
        disabled={cannotInput}
        class={classes.iconButton}
        onClick={() => send({ type: "reload" })}
      >
        <Icon name="refresh" aria-hidden="true" />
      </Button>
      <div title={url} class={classes.address}>
        {If(secure, () => (
          <Icon name="padlock" aria-hidden="true" />
        ))}
        <span>{address}</span>
      </div>
      <BrowserViewportMenu view={view} />
    </div>
  );
}

type ViewportChoice = Parameters<ReturnType<typeof useBrowserViewer>["chooseSize"]>[0];

/** Sizes the tab itself is set to. */
const TAB_SIZES: [ViewportChoice, string][] = [
  ["desktop", "Desktop · 1280 × 720"],
  ["laptop", "Laptop · 1120 × 630"],
  ["tablet", "Tablet · 820 × 1180"],
  ["phone", "Phone · 390 × 844"],
  ["match", "Match viewing area"],
  ["reset", "Restore original viewport"],
];

/** Ways of showing the tab here that leave the tab as it is. */
const PREVIEW_SIZES: [ViewportChoice, string][] = [
  ["fit", "Fit entire page"],
  ["zoom", "Zoom and pan"],
  ["actual", "Actual size"],
  ["exact", "Exact detail when still"],
];

function BrowserViewportMenu(props: Props) {
  const { view } = props;
  const { currentSize, cannotInput, chooseSize } = view;
  return (
    <Menu side="bottom" align="end">
      <Menu.Trigger>
        <Button
          variant="ghost"
          type="button"
          title="Change this tab’s browser viewport size"
          aria-label="Change browser viewport size"
          disabled={cannotInput}
          class={classes.resizeTrigger}
        >
          <BrowserViewportIcon />
          <span class={classes.viewportValue}>{currentSize}</span>
          <Icon name="caret" aria-hidden="true" class={classes.viewportCaret} />
        </Button>
      </Menu.Trigger>
      <OptionsMenuContent
        data-color-scheme="dark"
        aria-label="Browser viewport size"
        class={classes.viewportMenu}
      >
        <OptionsMenuLabel>Tab viewport</OptionsMenuLabel>
        {For(TAB_SIZES, ([size, label]) => (
          <OptionsMenuItem onClick={() => chooseSize(size)}>{label}</OptionsMenuItem>
        ))}
        <OptionsMenuLabel>Preview only</OptionsMenuLabel>
        {For(PREVIEW_SIZES, ([size, label]) => (
          <OptionsMenuItem onClick={() => chooseSize(size)}>{label}</OptionsMenuItem>
        ))}
      </OptionsMenuContent>
    </Menu>
  );
}
