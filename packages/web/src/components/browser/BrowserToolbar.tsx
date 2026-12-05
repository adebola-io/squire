import { Menu } from "innate-ui";
import { Cell, For, If } from "retend";
import { Button, Icon } from "squire-ui";

import { OptionsMenuContent, OptionsMenuItem, OptionsMenuLabel } from "@/components/ui/OptionsMenu";

import { BrowserCollapseIcon, BrowserViewportIcon } from "./BrowserChromeControls";
import { BrowserBackIcon, BrowserForwardIcon } from "./BrowserChromeIcons";
import { BrowserTabList } from "./BrowserTabList";
import type { BrowserViewerProps, useBrowserViewer } from "./useBrowserViewer";

import classes from "./Browser.module.css";

interface Props {
  view: ReturnType<typeof useBrowserViewer>;
}

interface ToolbarProps extends Props {
  kind: BrowserViewerProps["kind"];
  id: string;
  tabs: BrowserViewerProps["tabs"];
  onClose: () => void;
}

/** The Tabs toggle, navigation, the read-only location, the viewport menu and collapse. */
export function BrowserToolbar(props: ToolbarProps) {
  const { view, kind, id, tabs, onClose } = props;
  const { tab, cannotInput, send, selected, tabList, changeTab, remove } = view;
  const url = Cell.derived(() => tab.get()?.url ?? "");
  /** The site, then the rest of the address, as a browser's own address bar shows them. */
  const address = Cell.derived(() => {
    const value = url.get();
    try {
      const page = new URL(value);
      if (page.protocol !== "http:" && page.protocol !== "https:") return { host: value, rest: "" };
      const rest = page.pathname + page.search + page.hash;
      return { host: page.host, rest: rest === "/" ? "" : rest };
    } catch {
      return { host: value || "No live tab", rest: "" };
    }
  });
  const host = Cell.derived(() => address.get().host);
  const rest = Cell.derived(() => address.get().rest);
  const secure = Cell.derived(() => url.get().startsWith("https://"));

  return (
    <div class={classes.toolbar}>
      <BrowserTabList
        kind={kind}
        id={id}
        tabs={tabs}
        selected={selected}
        open={tabList}
        onOpenChange={(next) => tabList.set(next)}
        onSelect={changeTab}
        onRemove={remove}
      />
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
        <span>
          <span class={classes.addressHost}>{host}</span>
          {rest}
        </span>
      </div>
      <BrowserViewportMenu view={view} />
      <Button
        variant="ghost"
        type="button"
        title="Collapse browser viewer (Esc)"
        aria-label="Collapse browser viewer"
        class={classes.collapse}
        onClick={onClose}
      >
        <BrowserCollapseIcon />
      </Button>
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
      <OptionsMenuContent aria-label="Browser viewport size" class={classes.viewportMenu}>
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
