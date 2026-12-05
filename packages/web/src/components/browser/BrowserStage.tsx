import { Cell, If } from "retend";
import { Button, Icon } from "squire-ui";

import { BrowserControlOverlay } from "./BrowserControlOverlay";
import type { useBrowserViewer } from "./useBrowserViewer";

import classes from "./Browser.module.css";

interface Props {
  view: ReturnType<typeof useBrowserViewer>;
  onClose: () => void;
}

export function BrowserStage(props: Props) {
  const { view, onClose } = props;
  const {
    stage,
    surface,
    refreshOrigin,
    zoom,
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
  } = view;

  return (
    <main
      ref={stage}
      data-zoom={zoom}
      tabIndex={0}
      class={classes.stage}
      onKeyDown={keyDown}
      onPaste={paste}
      onWheel={wheel}
      onTouchStart={touchStart}
      onTouchMove={touchMove}
      onScroll={refreshOrigin}
      onPointerEnter={refreshOrigin}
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
      <BrowserStatusOverlay view={view} onClose={onClose} />
    </main>
  );
}

function BrowserStatusOverlay(props: Pick<Props, "view" | "onClose">) {
  const { view, onClose } = props;
  const { state, connectionStatusVisible, hasFrame, refresh } = view;
  const showStatus = Cell.derived(
    () => state.get() === "offline" || (state.get() !== "live" && connectionStatusVisible.get()),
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
