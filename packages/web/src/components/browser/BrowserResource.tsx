import { Cell, For, If, onSetup } from "retend";
import { Button, Dialog, Icon } from "squire-ui";

import {
  getSharedBrowserTabs,
  ownsTab,
  tabKey,
  type BrowserScopeKind,
  type BrowserViewport,
  type SharedBrowserTab,
} from "@/platform/browserViewer";
import { LOCAL_DEVICE, type DeviceId } from "@/platform/deviceScope";
import { onEventFrom } from "@/scopes/DesktopEventsScope";

import { BrowserFavicon } from "./BrowserFavicon";
import { BrowserViewer } from "./BrowserViewer";

import classes from "./Browser.module.css";

interface BrowserResourceProps {
  kind: BrowserScopeKind;
  id: string;
  variant?: "chat" | "thread";
  /** The computer whose tabs these are; this one unless the conversation lives elsewhere. */
  device?: Cell<DeviceId>;
  /** Notifies the parent when the shared browser dialog opens or closes. */
  onOpenChange?: (open: boolean) => void;
}

/** A conversation's or thread's badge for the computer's one browser. The badge counts the tabs
 * this scope controls; opening it shows every tab, labelled with the chat or thread using it. */
export function BrowserResource(props: BrowserResourceProps) {
  const { kind, id, variant } = props;
  const device = props.device ?? Cell.source<DeviceId>(LOCAL_DEVICE);
  const isThread = variant === "thread";
  const tabs = Cell.source<SharedBrowserTab[]>([]);
  const opened = Cell.source(false);
  const shellViewport = Cell.source<BrowserViewport>({ width: 1120, height: 630 });
  const threadMode = Cell.source(isThread);
  const chatMode = Cell.source(!isThread);
  const load = Cell.task(async () => {
    const result = await getSharedBrowserTabs(device.get(), { kind, id });
    tabs.set(result);
    if (opened.get() && result.length === 0) opened.set(false);
    const first = result.find((tab) => ownsTab(tab, kind, id));
    if (!opened.get() && first?.viewport) shellViewport.set(first.viewport);
  });
  const shellWidth = Cell.derived(() => shellViewport.get().width + "px");
  const shellAspect = Cell.derived(() =>
    String(shellViewport.get().width / shellViewport.get().height),
  );
  const shellInverseAspect = Cell.derived(() =>
    String(shellViewport.get().height / shellViewport.get().width),
  );
  const ownTabs = Cell.derived(() => tabs.get().filter((tab) => ownsTab(tab, kind, id)));
  const count = Cell.derived(() => ownTabs.get().length);
  // An open browser stays while other chats' tabs remain, even after this scope's last closes.
  const hasTabs = Cell.derived(() => count.get() > 0 || opened.get());
  const viewerReady = Cell.derived(() => opened.get() && tabs.get().length > 0);
  const viewerLoading = Cell.derived(() => opened.get() && tabs.get().length === 0);
  const label = Cell.derived(
    () => "Browser · " + count.get() + (count.get() === 1 ? " tab" : " tabs"),
  );
  const previewTabs = Cell.derived(() => ownTabs.get().slice(0, 3));
  const remaining = Cell.derived(() => Math.max(0, count.get() - 3));
  const showChatRemaining = Cell.derived(() => !isThread && remaining.get() > 0);
  const threadTabText = Cell.derived(() => (count.get() === 1 ? "1 tab" : count.get() + " tabs"));
  const rootClass = isThread ? classes.threadResource : classes.chatResource;
  const scope = kind + ":" + id;
  const failure = Cell.derived(() => load.error.get()?.message ?? null);
  const waitingWithoutError = Cell.derived(() => failure.get() === null);

  let queued = false;
  const refresh = async () => {
    if (load.pending.get()) {
      queued = true;
      return;
    }
    await load.runWith(null);
    if (queued) {
      queued = false;
      await refresh();
    }
  };
  const close = () => opened.set(false);
  const handleOpenChange = (next: boolean) => {
    opened.set(next);
    if (next) void refresh();
  };

  opened.listen((next) => {
    props.onOpenChange?.(next);
  });

  onSetup(() => {
    void refresh();
    return () => {
      if (opened.peek()) props.onOpenChange?.(false);
    };
  });
  // The tabs live on `device`, which announces their changes on its own socket.
  // Another scope's tabs matter only while the shared browser is showing them.
  onEventFrom(device, "browser.tabs.changed", (event) => {
    if (!event.scope || event.scope === scope || opened.get()) void refresh();
  });
  onEventFrom(device, "connection.opened", () => void refresh());

  return If(hasTabs, () => (
    <Dialog id={"browser-viewer-" + kind + "-" + id} open={opened} onOpenChange={handleOpenChange}>
      <div class={rootClass}>
        <Dialog.Trigger>
          <Button variant="outline" type="button" aria-label={label} class={classes.resourcePill}>
            <Icon name="browser" aria-hidden="true" class={classes.resourceIcon} />
            <span class={classes.resourceLabel}>Browser</span>
            {If(threadMode, () => (
              <span title="Browser active" class={classes.threadLiveDot} />
            ))}
            {If(threadMode, () => (
              <span class={classes.threadTabCount}>{threadTabText}</span>
            ))}
            {If(chatMode, () => (
              <span aria-hidden="true" class={classes.resourceFavicons}>
                {For(
                  previewTabs,
                  (tab) => (
                    <span class={classes.resourceFavicon}>
                      <BrowserFavicon url={tab.url} icon={tab.favicon} />
                    </span>
                  ),
                  { key: tabKey },
                )}
              </span>
            ))}
            {If(showChatRemaining, () => (
              <span class={classes.resourceExtra}>+{remaining}</span>
            ))}
          </Button>
        </Dialog.Trigger>
      </div>
      <Dialog.Content
        size="larger"
        ariaLabel="Browser viewer"
        class={classes.dialog}
        style={{
          "--browser-content-width": shellWidth,
          "--browser-content-aspect": shellAspect,
          "--browser-content-inverse-aspect": shellInverseAspect,
        }}
      >
        {If(viewerLoading, () => (
          <div role="status" class={classes.viewerLoading}>
            {If(waitingWithoutError, () => (
              <span>Opening browser…</span>
            ))}
            {If(failure, (message) => (
              <div>
                <p>{message}</p>
                <Button variant="ghost" type="button" onClick={() => void refresh()}>
                  Try again
                </Button>
              </div>
            ))}
          </div>
        ))}
        {If(viewerReady, () => (
          <BrowserViewer
            kind={kind}
            id={id}
            device={device}
            tabs={tabs}
            error={failure}
            onTabsChange={(next) => tabs.set(next)}
            onRefresh={refresh}
            onClose={close}
            onViewportChange={(size) => shellViewport.set(size)}
          />
        ))}
      </Dialog.Content>
    </Dialog>
  ));
}
