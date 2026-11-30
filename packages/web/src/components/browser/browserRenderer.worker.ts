// Dedicated browser viewer worker: owns the single `/live` WebSocket,
// WebCodecs H.264 VideoDecoder (with JPEG/PNG createImageBitmap fallback),
// and direct OffscreenCanvas({ alpha: false, desynchronized: true }) painting.
// The main thread stays completely off the media hot path.

import type {
  BrowserControl,
  BrowserInputEvent,
  InputOwner,
} from "@/platform/browserViewerProtocol";

import {
  BrowserViewerTransport,
  type DisplayInfo,
  type FocusRect,
  type InputOutcome,
  type PresentedGeometry,
  type TransportState,
} from "./browserTransport";

export type { DisplayInfo, FocusRect, InputOutcome, PresentedGeometry, TransportState };

export type WorkerInbound =
  | { type: "attach"; canvas: OffscreenCanvas }
  | { type: "connect"; url: string; display: DisplayInfo; exactDetail: boolean }
  | { type: "disconnect" }
  | { type: "reset" }
  | { type: "viewport"; display: DisplayInfo }
  | { type: "exactDetail"; enabled: boolean }
  | { type: "input"; event: BrowserInputEvent }
  | { type: "claim" };

export type WorkerOutbound =
  | { type: "ready"; ok: boolean }
  | { type: "state"; state: TransportState }
  | { type: "presented"; geometry: PresentedGeometry }
  | { type: "owner"; owner: InputOwner }
  | { type: "detail"; reduced: boolean }
  | { type: "paused"; paused: boolean }
  | { type: "input"; outcome: InputOutcome }
  | { type: "focus"; focus: FocusRect }
  | { type: "control"; control: BrowserControl | null }
  | { type: "terminal" };

interface WorkerScope {
  onmessage: ((event: MessageEvent<WorkerInbound>) => void) | null;
  postMessage(message: WorkerOutbound): void;
}

const scope = self as unknown as WorkerScope;
const post = (message: WorkerOutbound) => scope.postMessage(message);

let transport: BrowserViewerTransport | null = null;

scope.onmessage = (event) => {
  const message = event.data;
  switch (message.type) {
    case "attach":
      transport = new BrowserViewerTransport(
        message.canvas,
        {
          state: (state) => post({ type: "state", state }),
          presented: (geometry) => post({ type: "presented", geometry }),
          owner: (owner) => post({ type: "owner", owner }),
          detail: (reduced) => post({ type: "detail", reduced }),
          paused: (paused) => post({ type: "paused", paused }),
          input: (outcome) => post({ type: "input", outcome }),
          focus: (focus) => post({ type: "focus", focus }),
          control: (control) => post({ type: "control", control }),
          terminal: () => post({ type: "terminal" }),
        },
        { enableH264: true },
      );
      post({ type: "ready", ok: transport.context !== null });
      return;
    case "connect":
      transport?.connect(message.url, message.display, message.exactDetail);
      return;
    case "disconnect":
      transport?.disconnect();
      return;
    case "reset":
      transport?.reset();
      return;
    case "viewport":
      transport?.viewport(message.display);
      return;
    case "exactDetail":
      transport?.exactDetail(message.enabled);
      return;
    case "input":
      transport?.send(message.event);
      return;
    case "claim":
      transport?.claim();
      return;
  }
};
