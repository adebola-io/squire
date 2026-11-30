import {
  browserLiveSocketUrl,
  type BrowserInputEvent,
  type BrowserScopeKind,
} from "@/platform/browserViewer";
import type { DeviceId } from "@/platform/deviceScope";

import type { WorkerInbound, WorkerOutbound } from "./browserRenderer.worker";
import RendererWorker from "./browserRenderer.worker.ts?worker";
import {
  BrowserViewerTransport,
  type DisplayInfo,
  type FocusRect,
  type InputOutcome,
  type PresentedGeometry,
  type SessionCallbacks,
  type TransportState,
} from "./browserTransport";

export type {
  DisplayInfo,
  FocusRect,
  InputOutcome,
  PresentedGeometry,
  SessionCallbacks,
  TransportState,
};

interface ConnectRequest {
  url: string;
  display: DisplayInfo;
  exactDetail: boolean;
}

/** Owns the viewer `<canvas>` and streams pixels off the main thread via
 * `browserRenderer.worker.ts` (single WebSocket + WebCodecs H.264 +
 * `OffscreenCanvas`). Falls back to main-thread JPEG/PNG rendering only on
 * browsers that lack `transferControlToOffscreen`. */
export class BrowserSession {
  private container: HTMLElement | null = null;
  private canvas: HTMLCanvasElement | null = null;
  private worker: Worker | null = null;
  private workerReady = false;
  private pendingConnect: ConnectRequest | null = null;
  private fallback: BrowserViewerTransport | null = null;
  private disposed = false;

  constructor(
    private readonly frameClass: string,
    private readonly callbacks: SessionCallbacks,
  ) {}

  attach(container: HTMLElement) {
    if (this.disposed || this.container === container) return;
    this.container = container;
    if (this.canvas) {
      container.replaceChildren(this.canvas);
      return;
    }
    const canvas = document.createElement("canvas");
    canvas.className = this.frameClass;
    container.replaceChildren(canvas);
    this.canvas = canvas;

    if (typeof canvas.transferControlToOffscreen === "function") {
      try {
        const offscreen = canvas.transferControlToOffscreen();
        const worker = new RendererWorker();
        this.worker = worker;
        worker.onmessage = (event: MessageEvent<WorkerOutbound>) => {
          if (this.disposed || this.worker !== worker) return;
          this.onWorkerMessage(event.data);
        };
        worker.onerror = (event: ErrorEvent) => {
          if (this.disposed || this.worker !== worker) return;
          const detail = event?.message ? `:${event.message.slice(0, 80)}` : "";
          this.switchToFallback(`fallback:worker-error${detail}`);
        };
        const msg: WorkerInbound = { type: "attach", canvas: offscreen };
        worker.postMessage(msg, [offscreen]);
        return;
      } catch (err) {
        this.worker?.terminate();
        this.worker = null;
        const msg = err instanceof Error ? err.message.slice(0, 80) : "init";
        this.switchToFallback(`fallback:worker-catch:${msg}`);
        return;
      }
    }
    this.switchToFallback("fallback:no-offscreen");
  }

  private onWorkerMessage(message: WorkerOutbound) {
    switch (message.type) {
      case "ready":
        if (!message.ok) {
          this.switchToFallback("fallback:worker-no-2d-context");
          return;
        }
        this.workerReady = true;
        if (this.pendingConnect) {
          const req = this.pendingConnect;
          this.pendingConnect = null;
          this.post({ type: "connect", ...req });
        }
        return;
      case "state":
        this.callbacks.state(message.state);
        return;
      case "presented":
        this.callbacks.presented(message.geometry);
        return;
      case "owner":
        this.callbacks.owner(message.owner);
        return;
      case "detail":
        this.callbacks.detail(message.reduced);
        return;
      case "paused":
        this.callbacks.paused(message.paused);
        return;
      case "input":
        this.callbacks.input(message.outcome);
        return;
      case "focus":
        this.callbacks.focus(message.focus);
        return;
      case "control":
        this.callbacks.control(message.control);
        return;
      case "terminal":
        this.callbacks.terminal();
        return;
    }
  }

  private switchToFallback(reason: string) {
    this.worker?.terminate();
    this.worker = null;
    this.workerReady = false;
    // A canvas whose control was transferred cannot acquire a 2d context; replace it.
    const fresh = document.createElement("canvas");
    fresh.className = this.frameClass;
    this.canvas = fresh;
    this.container?.replaceChildren(fresh);
    this.fallback = new BrowserViewerTransport(fresh, this.callbacks, { h264Reason: reason });
    if (this.pendingConnect) {
      const req = this.pendingConnect;
      this.pendingConnect = null;
      this.fallback.connect(req.url, req.display, req.exactDetail);
    }
  }

  private post(message: WorkerInbound) {
    this.worker?.postMessage(message);
  }

  connect(
    device: DeviceId,
    kind: BrowserScopeKind,
    id: string,
    tab: string,
    display: DisplayInfo,
    exactDetail: boolean,
  ) {
    if (this.disposed) return;
    const url = browserLiveSocketUrl(device, kind, id, tab);
    if (this.fallback) {
      this.fallback.connect(url, display, exactDetail);
      return;
    }
    if (!this.worker || !this.workerReady) {
      this.pendingConnect = { url, display, exactDetail };
      return;
    }
    this.post({ type: "connect", url, display, exactDetail });
  }

  disconnect() {
    this.pendingConnect = null;
    if (this.fallback) this.fallback.disconnect();
    else this.post({ type: "disconnect" });
  }

  reset() {
    if (this.fallback) this.fallback.reset();
    else this.post({ type: "reset" });
  }

  viewport(display: DisplayInfo) {
    if (this.pendingConnect) this.pendingConnect.display = display;
    if (this.fallback) this.fallback.viewport(display);
    else if (this.workerReady) this.post({ type: "viewport", display });
  }

  exactDetail(enabled: boolean) {
    if (this.pendingConnect) this.pendingConnect.exactDetail = enabled;
    if (this.fallback) this.fallback.exactDetail(enabled);
    else if (this.workerReady) this.post({ type: "exactDetail", enabled });
  }

  send(event: BrowserInputEvent) {
    if (this.fallback) this.fallback.send(event);
    else if (this.workerReady) this.post({ type: "input", event });
  }

  claim() {
    if (this.fallback) this.fallback.claim();
    else if (this.workerReady) this.post({ type: "claim" });
  }

  dispose() {
    if (this.disposed) return;
    this.disposed = true;
    this.pendingConnect = null;
    this.fallback?.disconnect();
    this.fallback = null;
    if (this.worker) {
      this.post({ type: "disconnect" });
      this.worker.terminate();
      this.worker = null;
    }
    this.container?.replaceChildren();
    this.container = null;
    this.canvas = null;
  }
}
