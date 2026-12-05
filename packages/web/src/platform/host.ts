import { getActiveRenderer } from "retend";

/**
 * Platform services the app needs beyond rendering. Everything here reads the platform through the
 * active Retend renderer's host, the same way `retend-utils` hooks do, so a renderer for another
 * platform supplies them without touching callers. Call these at render or event time, not at
 * module load: the renderer is set when the app mounts.
 */
function host(): Window & typeof globalThis {
  return getActiveRenderer().host;
}

export type StorageArea = "local" | "session";

/** Handle to an external window opened for OAuth or sign-in. */
export interface ExternalPopupHandle {
  navigate: (url: string) => void;
  close: () => void;
  isOpen: () => boolean;
}

/** Write plain text to the clipboard. Returns false when the platform refuses. */
export async function copyToClipboard(text: string): Promise<boolean> {
  try {
    await host().navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}

/** Open a URL outside the app. */
export function openExternalUrl(url: string): void {
  host().open(url, "_blank", "noopener");
}

/** Reload the current window after an in-place server update completes. */
export function reloadWindow(): void {
  host().location.reload();
}

/**
 * Open an empty external window synchronously during a user gesture, so the platform does not
 * block an authorization URL that arrives asynchronously.
 */
export function openExternalPopup(target: string, features?: string): ExternalPopupHandle | null {
  const popup = host().open("", target, features);
  if (popup === null) return null;
  return {
    navigate: (url) => {
      popup.location.href = url;
    },
    close: () => popup.close(),
    isOpen: () => !popup.closed,
  };
}

/** Primary user locale for formatting dates and times. */
export function getLocale(): string | undefined {
  return host().navigator.languages[0];
}

interface UserAgentData {
  platform?: string;
}

interface NavigatorWithUAData extends Navigator {
  userAgentData?: UserAgentData;
}

/**
 * Whether the client is an Apple platform (macOS, iPadOS or iOS), where ⌘ is the primary
 * modifier: shortcut hints use macOS symbols and the remote browser gets Mac key semantics.
 */
export function isMacOS(): boolean {
  const navigator = host().navigator as NavigatorWithUAData;
  const platform = navigator.userAgentData?.platform || navigator.platform || navigator.userAgent;
  return /mac|iphone|ipad|ipod/i.test(platform);
}

/** Display pixel ratio of the active host window. */
export function getDevicePixelRatio(): number {
  return host().devicePixelRatio || 1;
}

/** Whether `element` currently owns focus in the active host document. */
export function isFocused(element: Element | null): boolean {
  return element !== null && host().document.activeElement === element;
}

/** Resolve a root-relative path to a WebSocket URL on the app's own server. */
export function getWebSocketUrl(path: string): string {
  const { protocol, host: origin } = host().location;
  return `${protocol === "https:" ? "wss:" : "ws:"}//${origin}${path}`;
}

export interface PickFilesOptions {
  accept?: string;
  multiple?: boolean;
}

/**
 * Open the host file picker and resolve with chosen files (empty on cancel). On engines without
 * the `cancel` event on file inputs, dismissing the picker leaves the promise unsettled.
 */
export function pickFiles(options: PickFilesOptions = {}): Promise<File[]> {
  return new Promise((resolve) => {
    const input = host().document.createElement("input");
    input.type = "file";
    if (options.accept) input.accept = options.accept;
    if (options.multiple) input.multiple = true;
    input.addEventListener("change", () => {
      resolve(input.files ? Array.from(input.files) : []);
    });
    input.addEventListener("cancel", () => {
      resolve([]);
    });
    input.click();
  });
}

/** Encode a Blob as a `data:<mime>;base64,...` URI through the host's async `FileReader`. */
export function blobToDataUrl(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new (host().FileReader)();
    reader.onload = () => resolve(String(reader.result));
    reader.onerror = () => reject(reader.error ?? new Error("Could not read file."));
    reader.readAsDataURL(blob);
  });
}

/** Encode a Blob's bytes as base64 through the host's async `FileReader`. */
export async function blobToBase64(blob: Blob): Promise<string> {
  const dataUrl = await blobToDataUrl(blob);
  const comma = dataUrl.indexOf(",");
  return comma === -1 ? dataUrl : dataUrl.slice(comma + 1);
}

/** An element's border box in window coordinates. */
export interface ElementRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

/**
 * Measure an element's border box. Asynchronous, like retend-gpui's `node.measure()`, so callers
 * keep the result rather than reading layout in the middle of handling an event.
 */
export async function measureElement(element: HTMLElement): Promise<ElementRect> {
  return element.getBoundingClientRect();
}

export interface ImageDimensions {
  width: number;
  height: number;
}

/** Create a temporary object URL for a Blob/File through the active renderer host. */
export function createObjectUrl(blob: Blob): string {
  return host().URL.createObjectURL(blob);
}

/** Release an object URL previously created with `createObjectUrl`. */
export function revokeObjectUrl(url: string): void {
  host().URL.revokeObjectURL(url);
}

/** Decode an image's display dimensions (respecting EXIF orientation) via the renderer host. */
export async function decodeImageSize(blob: Blob): Promise<ImageDimensions | null> {
  if (!blob.type.startsWith("image/")) return null;
  const win = host();
  if (typeof win.createImageBitmap === "function") {
    try {
      const bitmap = await win.createImageBitmap(blob);
      try {
        return bitmap.width > 0 && bitmap.height > 0
          ? { width: bitmap.width, height: bitmap.height }
          : null;
      } finally {
        bitmap.close();
      }
    } catch {
      // Fall through for formats `createImageBitmap` cannot decode (such as SVG).
    }
  }
  const url = win.URL.createObjectURL(blob);
  try {
    return await new Promise((resolve) => {
      const image = new win.Image();
      image.onload = () =>
        resolve(
          image.naturalWidth > 0 && image.naturalHeight > 0
            ? { width: image.naturalWidth, height: image.naturalHeight }
            : null,
        );
      image.onerror = () => resolve(null);
      image.src = url;
    });
  } finally {
    win.URL.revokeObjectURL(url);
  }
}

/** The storage area, or null where the platform forbids it (private browsing, say). */
function storage(area: StorageArea): Storage | null {
  try {
    return area === "local" ? host().localStorage : host().sessionStorage;
  } catch {
    return null;
  }
}

export function readStorageItem(area: StorageArea, key: string): string | null {
  return storage(area)?.getItem(key) ?? null;
}

/** Write or remove a string. A full or forbidden store leaves the session working without it. */
export function writeStorageItem(area: StorageArea, key: string, value: string | null): void {
  try {
    if (value === null) storage(area)?.removeItem(key);
    else storage(area)?.setItem(key, value);
  } catch {
    // Quota exceeded: the value just is not remembered.
  }
}

/**
 * Apply the resolved color scheme to the document root and the theme-aware favicon. The favicon
 * follows the app's choice because an SVG favicon's media queries cannot see the app's override.
 */
export function applyHostColorScheme(scheme: "light" | "dark"): void {
  const { document } = host();
  document.documentElement.dataset.colorScheme = scheme;
  const href = `/favicon-${scheme}.svg?v=7`;
  const previous = document.querySelector<HTMLLinkElement>('link[rel="icon"]');
  if (previous?.getAttribute("href") === href) return;
  const favicon = document.createElement("link");
  favicon.rel = "icon";
  favicon.type = "image/svg+xml";
  favicon.href = href;
  if (previous) previous.replaceWith(favicon);
  else document.head.append(favicon);
}
