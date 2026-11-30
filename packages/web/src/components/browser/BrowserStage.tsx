import { Cell, If } from "retend";
import { Button, Icon } from "squire-ui";

import { BrowserControlOverlay } from "./BrowserControlOverlay";
import { BrowserOverview } from "./BrowserOverview";
import type { useBrowserViewer, BrowserViewerProps } from "./useBrowserViewer";

import classes from "./Browser.module.css";

interface Props {
  view: ReturnType<typeof useBrowserViewer>;
  kind: BrowserViewerProps["kind"];
  id: string;
  device: BrowserViewerProps["device"];
  tabs: BrowserViewerProps["tabs"];
  onClose: () => void;
}

export function BrowserStage(props: Props) {
  const { view, kind, id, device, tabs, onClose } = props;
  const {
    stage,
    surface,
    zoom,
    overview,
    selected,
    hasFrame,
    surfaceWidth,
    surfaceHeight,
    click,
    pointerDown,
    pointerMove,
    pointerUp,
    contextMenu,
    wheel,
    touchStart,
    touchMove,
    keyDown,
    paste,
    changeTab,
    remove,
  } = view;

  const handleKeyDown = (event: KeyboardEvent) => {
    if (!overview.get()) keyDown(event);
  };
  const handlePaste = (event: ClipboardEvent) => {
    if (!overview.get()) paste(event);
  };
  const handleWheel = (event: WheelEvent) => {
    if (!overview.get()) wheel(event);
  };
  const handleTouchStart = (event: TouchEvent) => {
    if (!overview.get()) touchStart(event);
  };
  const handleTouchMove = (event: TouchEvent) => {
    if (!overview.get()) touchMove(event);
  };

  return (
    <main
      ref={stage}
      data-zoom={zoom}
      tabIndex={0}
      class={classes.stage}
      onKeyDown={handleKeyDown}
      onPaste={handlePaste}
      onWheel={handleWheel}
      onTouchStart={handleTouchStart}
      onTouchMove={handleTouchMove}
    >
      <div class={classes.surface} style={{ width: surfaceWidth, height: surfaceHeight }}>
        {/* One authoritative image surface; the renderer owns its canvas. */}
        <div
          ref={surface}
          role="img"
          aria-label="Live browser tab"
          data-ready={hasFrame}
          class={classes.picture}
          onClick={click}
          onPointerDown={pointerDown}
          onPointerMove={pointerMove}
          onPointerUp={pointerUp}
          onPointerCancel={pointerUp}
          onContextMenu={contextMenu}
          style={{ width: surfaceWidth, height: surfaceHeight }}
        />
        <BrowserControlOverlay view={view} />
      </div>
      {If(overview, () => (
        <BrowserOverview
          tabs={tabs}
          selected={selected}
          kind={kind}
          id={id}
          device={device}
          onSelect={changeTab}
          onRemove={remove}
          onClose={() => overview.set(false)}
        />
      ))}
      <BrowserStatusOverlay view={view} onClose={onClose} />
    </main>
  );
}

function BrowserStatusOverlay(props: Pick<Props, "view" | "onClose">) {
  const { view, onClose } = props;
  const { state, overview, connectionStatusVisible, hasFrame, refresh } = view;
  const showStatus = Cell.derived(
    () =>
      !overview.get() &&
      (state.get() === "offline" || (state.get() !== "live" && connectionStatusVisible.get())),
  );
  const connecting = Cell.derived(() => state.get() === "connecting");
  const reconnecting = Cell.derived(() => state.get() === "reconnecting");
  const offline = Cell.derived(() => state.get() === "offline");

  return If(showStatus, () => (
    <div data-previous-frame={hasFrame} role="status" class={classes.statusOverlay}>
      {If(connecting, () => (
        <div class={classes.statusPill}>
          <span aria-hidden="true" class={classes.statusSpinner} />
          <span>Connecting to the browser…</span>
        </div>
      ))}
      {If(reconnecting, () => (
        <div class={classes.statusPill}>
          <span aria-hidden="true" class={classes.statusSpinner} />
          <span class={classes.statusMessage}>
            Connection lost. Reconnecting…
            <small>Input is paused until the stream is back</small>
          </span>
        </div>
      ))}
      {If(offline, () => (
        <div class={classes.offlineCard}>
          <span class={classes.offlineIcon}>
            <Icon name="browser" aria-hidden="true" />
          </span>
          <h2>Can’t reach the browser host</h2>
          <p>
            The device running this browser may be asleep, offline, or no longer running Squire.
            Your tabs remain open there and can reappear when the connection returns.
          </p>
          <div class={classes.offlineActions}>
            <Button variant="outline" type="button" class={classes.offlineRetry} onClick={refresh}>
              Try again
            </Button>
            <Button variant="ghost" type="button" onClick={onClose}>
              Back to chat
            </Button>
          </div>
        </div>
      ))}
    </div>
  ));
}
