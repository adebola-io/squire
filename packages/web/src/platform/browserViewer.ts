import type { BrowserViewport } from "./browserViewerProtocol";
import { desktopGet, desktopPost, DesktopRequestError } from "./desktopClient";
import { devicePath, type DeviceId } from "./deviceScope";
import { getWebSocketUrl } from "./host";

export {
  BIN_H264,
  BIN_JPEG,
  BIN_PNG,
  FLAG_KEYFRAME,
  FLAG_PAINTOVER,
  parseAvcCodec,
  parseFrameHeader,
  VIEWER_HEADER_BYTES,
  type BrowserControl,
  type BrowserControlKind,
  type BrowserControlRect,
  type BrowserInputEvent,
  type BrowserSelectOption,
  type BrowserViewport,
  type FrameHeader,
  type InputOwner,
  type PointerButton,
} from "./browserViewerProtocol";

/** Browser viewer API for one computer. Tab handles are capabilities only when paired with a
 * server-validated conversation or Connection thread association. */
export type BrowserScopeKind = "conversation" | "thread";

export interface BrowserTab {
  tab: string;
  title: string;
  url: string;
  /** The page's own icon as a data URL, read by its computer; null or absent until it is read,
   * when the page names none, and from computers that predate it. */
  favicon?: string | null;
  viewport: BrowserViewport | null;
  defaultViewport: BrowserViewport | null;
  headless: boolean;
  opener?: string;
  private: boolean;
}

/** A tab row's key: a row is drawn from its tab once, so it is drawn again when what it shows
 * changes, such as after a navigation or once the page's icon has been read. */
export const tabKey = (tab: BrowserTab) =>
  `${tab.tab}|${tab.url}|${tab.title}|${tab.favicon ? "icon" : ""}`;

/** The tab route on its own, before `devicePath` puts it on a computer. */
function tabPath(kind: BrowserScopeKind, id: string, tab?: string) {
  const base = "/desktop/browser/" + kind + "/" + encodeURIComponent(id) + "/tabs";
  return tab === undefined ? base : base + "/" + encodeURIComponent(tab);
}

export function browserTabPath(device: DeviceId, kind: BrowserScopeKind, id: string, tab?: string) {
  return devicePath(device, tabPath(kind, id, tab));
}

export interface BrowserThreadPresence {
  id: string;
  count: number;
}

export interface BrowserPresence {
  conversations: string[];
  threads: BrowserThreadPresence[];
}

/** One lightweight lookup covers every row without opening or capturing tabs. */
export function getBrowserPresence(device: DeviceId, signal?: AbortSignal) {
  return desktopGet<BrowserPresence>(device, "/desktop/browser/active-conversations", signal);
}

interface BrowserTabList {
  tabs: BrowserTab[];
}

export async function getBrowserTabs(
  device: DeviceId,
  kind: BrowserScopeKind,
  id: string,
  signal?: AbortSignal,
) {
  const result = await desktopGet<BrowserTabList>(device, tabPath(kind, id), signal);
  return result.tabs;
}

/** Close the real browser page, not merely its association with the conversation. */
export async function closeBrowserTab(
  device: DeviceId,
  kind: BrowserScopeKind,
  id: string,
  tab: string,
) {
  try {
    await desktopPost(device, tabPath(kind, id, tab) + "/close");
  } catch (error) {
    if (error instanceof DesktopRequestError && error.status === 404) {
      throw new Error("This browser tab is no longer available.");
    }
    throw error;
  }
}

export function browserThumbnailUrl(
  device: DeviceId,
  kind: BrowserScopeKind,
  id: string,
  tab: string,
) {
  return browserTabPath(device, kind, id, tab) + "/thumbnail";
}

export function browserLiveSocketUrl(
  device: DeviceId,
  kind: BrowserScopeKind,
  id: string,
  tab: string,
) {
  return getWebSocketUrl(browserTabPath(device, kind, id, tab) + "/live");
}
