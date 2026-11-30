// Pure zero-dependency wire protocol definitions for the browser viewer
// (Protocol v3). Imported by both the main thread (`browserViewer.ts`) and
// the dedicated Web Worker (`browserRenderer.worker.ts`) so the Worker never
// pulls in Retend, Valibot, or DOM platform code.

export interface BrowserViewport {
  width: number;
  height: number;
}

export const BIN_H264 = 0x01;
export const BIN_JPEG = 0x02;
export const BIN_PNG = 0x03;
export const FLAG_KEYFRAME = 0x01;
export const FLAG_PAINTOVER = 0x02;
export const VIEWER_HEADER_BYTES = 20;

export type InputOwner = "self" | "other" | "none";

/** Modifier bitmask as Chromium expects: Alt 1, Control 2, Meta 4, Shift 8. */
export type PointerButton = "left" | "middle" | "right" | "back" | "forward";

export type BrowserControlKind =
  | "select"
  | "date"
  | "time"
  | "datetime-local"
  | "month"
  | "week"
  | "color";

export interface BrowserControlRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface BrowserSelectOption {
  index: number;
  label: string;
  value: string;
  disabled: boolean;
  group?: string;
}

export interface BrowserControl {
  controlId: string;
  kind: BrowserControlKind;
  rect: BrowserControlRect;
  selectedIndex?: number;
  options?: BrowserSelectOption[];
  value?: string;
  min?: string;
  max?: string;
  step?: string;
}

export type BrowserInputEvent =
  | { type: "pointerMove"; x: number; y: number; buttons: number; modifiers: number }
  | {
      type: "pointerDown" | "pointerUp";
      x: number;
      y: number;
      button: PointerButton;
      buttons: number;
      modifiers: number;
      clickCount: number;
    }
  | { type: "click"; x: number; y: number }
  | { type: "wheel"; x: number; y: number; dx: number; dy: number; modifiers?: number }
  | {
      type: "keyDown" | "keyUp" | "key";
      key: string;
      code?: string;
      modifiers?: number;
      primary?: boolean;
      mac?: boolean;
    }
  | { type: "text" | "composition"; text: string }
  | { type: "clipboard"; op: "copy" | "cut" }
  | {
      type: "control";
      controlId: string;
      kind: BrowserControlKind;
      selectedIndex?: number;
      value?: string;
    }
  | { type: "resize"; width: number; height: number }
  | { type: "back" | "forward" | "reload" };

export interface FrameHeader {
  frameType: number;
  flags: number;
  frameId: number;
  geometryEpoch: number;
  cssWidth: number;
  cssHeight: number;
  pixelWidth: number;
  pixelHeight: number;
}

/** Zero-allocation DataView parser for the 20-byte viewer binary frame header. */
export function parseFrameHeader(buffer: ArrayBuffer): FrameHeader | null {
  if (buffer.byteLength <= VIEWER_HEADER_BYTES) return null;
  const view = new DataView(buffer);
  const frameType = view.getUint8(0);
  if (frameType !== BIN_H264 && frameType !== BIN_JPEG && frameType !== BIN_PNG) return null;
  const cssWidth = view.getUint16(10);
  const cssHeight = view.getUint16(12);
  const pixelWidth = view.getUint16(14);
  const pixelHeight = view.getUint16(16);
  if (
    cssWidth === 0 ||
    cssHeight === 0 ||
    pixelWidth === 0 ||
    pixelHeight === 0 ||
    cssWidth > 16384 ||
    cssHeight > 16384 ||
    pixelWidth > 16384 ||
    pixelHeight > 16384
  ) {
    return null;
  }
  return {
    frameType,
    flags: view.getUint8(1),
    frameId: view.getUint32(2),
    geometryEpoch: view.getUint32(6),
    cssWidth,
    cssHeight,
    pixelWidth,
    pixelHeight,
  };
}

/** Extracts `avc1.PPCCLL` codec string from an Annex-B H.264 access unit containing an SPS. */
export function parseAvcCodec(data: Uint8Array): string {
  for (let i = 0; i + 6 < data.length; i++) {
    if (data[i] !== 0 || data[i + 1] !== 0) continue;
    let nalOffset = -1;
    if (data[i + 2] === 1) nalOffset = i + 3;
    else if (data[i + 2] === 0 && data[i + 3] === 1) nalOffset = i + 4;
    if (nalOffset < 0 || nalOffset + 3 >= data.length) continue;
    if ((data[nalOffset] & 0x1f) === 7) {
      const hex = (n: number) => n.toString(16).padStart(2, "0");
      return `avc1.${hex(data[nalOffset + 1])}${hex(data[nalOffset + 2])}${hex(data[nalOffset + 3])}`;
    }
  }
  return "avc1.42c01f";
}
