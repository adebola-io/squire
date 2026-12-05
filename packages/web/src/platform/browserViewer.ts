import type { BrowserViewport } from "./browserViewerProtocol";
import { desktopGet, desktopPost, DesktopRequestError } from "./desktopClient";
import type { ModelRef } from "./desktopEvents";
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

/** A conversation or Connection thread, which tabs belong to. */
export interface BrowserScope {
  kind: BrowserScopeKind;
  id: string;
}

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
  /** An agent is acting in this tab now, or was moments ago; absent from older computers. */
  working?: boolean;
}

/** A conversation or Connection thread that controls a tab, as its computer names it. */
export interface BrowserTabOwner extends BrowserScope {
  /** Empty when the computer could not say, such as one that predates the shared list. */
  title: string;
  /** A conversation's current model. */
  model?: ModelRef | null;
  /** A thread's client, as it registered itself. */
  client?: string;
}

/** A tab of the computer's one browser, with every conversation and thread it belongs to. */
export interface SharedBrowserTab extends BrowserTab {
  owners: BrowserTabOwner[];
}

/** The owner a tab is reached through: `preferred` when it owns the tab, else its first. The
 * server accepts a tab handle only alongside a scope that owns it. */
export function tabOwner(tab: SharedBrowserTab, preferred?: BrowserScope): BrowserTabOwner {
  return (
    tab.owners.find((owner) => owner.kind === preferred?.kind && owner.id === preferred.id) ??
    tab.owners[0]
  );
}

export function ownsTab(tab: SharedBrowserTab, kind: BrowserScopeKind, id: string) {
  return tab.owners.some((owner) => owner.kind === kind && owner.id === id);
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

interface SharedBrowserTabList {
  tabs: SharedBrowserTab[];
}

/** Every tab of the computer's one browser. A computer that predates the shared list answers
 * with only the tabs of `fallback`, owned by it alone. */
export async function getSharedBrowserTabs(
  device: DeviceId,
  fallback: BrowserScope,
  signal?: AbortSignal,
): Promise<SharedBrowserTab[]> {
  try {
    const result = await desktopGet<SharedBrowserTabList>(device, "/desktop/browser/tabs", signal);
    return result.tabs.filter((tab) => tab.owners.length > 0);
  } catch (error) {
    if (!(error instanceof DesktopRequestError && error.status === 404)) throw error;
    const tabs = await getBrowserTabs(device, fallback.kind, fallback.id, signal);
    return tabs.map((tab) => ({ ...tab, owners: [{ ...fallback, title: "" }] }));
  }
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

export function browserLiveSocketUrl(
  device: DeviceId,
  kind: BrowserScopeKind,
  id: string,
  tab: string,
) {
  return getWebSocketUrl(browserTabPath(device, kind, id, tab) + "/live");
}
