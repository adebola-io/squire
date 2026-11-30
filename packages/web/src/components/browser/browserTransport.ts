import {
  BIN_H264,
  BIN_JPEG,
  BIN_PNG,
  FLAG_KEYFRAME,
  parseAvcCodec,
  parseFrameHeader,
  VIEWER_HEADER_BYTES,
  type BrowserControl,
  type BrowserInputEvent,
  type BrowserViewport,
  type FrameHeader,
  type InputOwner,
} from "@/platform/browserViewerProtocol";

export interface DisplayInfo {
  displayWidth: number;
  displayHeight: number;
  dpr: number;
}

export type TransportState = "connecting" | "live" | "reconnecting" | "offline";

export interface PresentedGeometry {
  geometryEpoch: number;
  cssWidth: number;
  cssHeight: number;
  pixelWidth: number;
  pixelHeight: number;
}

export interface FocusRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface InputOutcome {
  ok: boolean;
  message?: string;
  code?: string;
  viewport?: BrowserViewport;
  clipboardText?: string;
}

export interface SessionCallbacks {
  presented(geometry: PresentedGeometry): void;
  state(state: TransportState): void;
  input(outcome: InputOutcome): void;
  focus(focus: FocusRect): void;
  control(control: BrowserControl | null): void;
  owner(owner: InputOwner): void;
  detail(reduced: boolean): void;
  paused(paused: boolean): void;
  terminal(): void;
}

type ViewerCanvas = HTMLCanvasElement | OffscreenCanvas;
type ViewerContext2D = CanvasRenderingContext2D | OffscreenCanvasRenderingContext2D;

interface PendingImage {
  header: FrameHeader;
  payload: Uint8Array<ArrayBuffer>;
}

const TAB_CLOSED = 4404;
const SCOPE_REVOKED = 4403;
const RECONNECT_MS = [250, 500, 1000, 2000, 5000];
const MAX_ATTEMPTS = 8;
const FIRST_FRAME_MS = 8000;
const KEYFRAME_REQUEST_MS = 500;
const FRAME_TIMESTAMP_US = 33_333;
const H264_PROBE_CODECS = ["avc1.4d0020", "avc1.42c01f", "avc1.42001f", "avc1.640028"] as const;

const backoff = (attempt: number) =>
  RECONNECT_MS[Math.min(attempt, RECONNECT_MS.length - 1)] * (0.8 + Math.random() * 0.4);

const isInputOwner = (value: unknown): value is InputOwner =>
  value === "self" || value === "other" || value === "none";

async function supportsAccel(accel: HardwareAcceleration): Promise<boolean> {
  for (const codec of H264_PROBE_CODECS) {
    try {
      const check = await VideoDecoder.isConfigSupported({
        codec,
        optimizeForLatency: true,
        hardwareAcceleration: accel,
      });
      if (check.supported === true) return true;
    } catch {
      /* try next codec profile */
    }
  }
  return false;
}

interface TransportOptions {
  enableH264?: boolean;
  h264Reason?: string;
}

/** Shared `/live` WebSocket transport + canvas renderer used both in the
 * dedicated OffscreenCanvas worker (with WebCodecs H.264) and in the
 * main-thread JPEG/PNG fallback. */
export class BrowserViewerTransport {
  readonly context: ViewerContext2D | null;
  private readonly enableH264: boolean;
  private h264Mode: Promise<HardwareAcceleration | null> | null = null;
  private h264Accel: HardwareAcceleration = "prefer-hardware";
  private h264Reason: string;
  private h264SoftwareSupported = false;
  private h264Disabled = false;
  private decodeErrors = 0;
  private decoderFramesIn = 0;
  private decoderFramesOut = 0;
  private firstFrameInAt = 0;

  private url: string | null = null;
  private display: DisplayInfo = { displayWidth: 1280, displayHeight: 720, dpr: 1 };
  private exact = false;
  private socket: WebSocket | null = null;
  private attempts = 0;
  private retryTimer: ReturnType<typeof setTimeout> | undefined;
  private firstFrameTimer: ReturnType<typeof setTimeout> | undefined;
  private live = false;
  private nextId = 1;
  private inputSeq = 0;

  private presented: PresentedGeometry | null = null;
  private pendingGeometry: number | null = null;

  private decoder: VideoDecoder | null = null;
  private decoderCodec = "";
  private decoderWidth = 0;
  private decoderHeight = 0;
  private waitingForKeyframe = true;
  private keyframeAt = 0;
  private readonly videoMeta = new Map<number, FrameHeader>();

  private pendingImage: PendingImage | null = null;
  private decodingImage = false;

  constructor(
    private readonly canvas: ViewerCanvas,
    private readonly callbacks: SessionCallbacks,
    options: TransportOptions = {},
  ) {
    this.enableH264 = options.enableH264 === true;
    this.h264Reason = options.h264Reason ?? "pending";
    this.context =
      (this.enableH264
        ? (canvas.getContext("2d", {
            alpha: false,
            desynchronized: true,
          } as CanvasRenderingContext2DSettings) as ViewerContext2D | null)
        : null) ??
      (canvas.getContext("2d", { alpha: false }) as ViewerContext2D | null) ??
      (canvas.getContext("2d") as ViewerContext2D | null);
  }

  connect(url: string, display: DisplayInfo, exactDetail: boolean) {
    this.url = url;
    this.display = display;
    this.exact = exactDetail;
    this.attempts = 0;
    this.inputSeq = 0;
    this.pendingGeometry = null;
    this.openSocket();
  }

  disconnect() {
    if (this.socket?.readyState === WebSocket.OPEN) this.sendJson("close", {});
    this.url = null;
    this.teardownSocket();
  }

  reset() {
    this.presented = null;
    this.pendingGeometry = null;
    this.resetDecoder();
    this.pendingImage = null;
    if (this.context) this.context.clearRect(0, 0, this.canvas.width, this.canvas.height);
  }

  viewport(display: DisplayInfo) {
    this.display = display;
    this.sendJson("viewport", { ...display });
  }

  exactDetail(enabled: boolean) {
    this.exact = enabled;
    this.sendJson("exactDetail", { enabled });
  }

  send(event: BrowserInputEvent) {
    if (!this.presented || !this.live || this.pendingGeometry !== null) return;
    this.inputSeq += 1;
    this.sendJson("input", {
      inputSeq: this.inputSeq,
      geometryEpoch: this.presented.geometryEpoch,
      event,
    });
  }

  claim() {
    this.sendJson("claimInput", {});
  }

  private detectH264(): Promise<HardwareAcceleration | null> {
    if (!this.enableH264 || this.h264Disabled) return Promise.resolve(null);
    this.h264Mode ??= (async () => {
      if (typeof VideoDecoder !== "function") {
        this.h264Reason = "worker:no-videodecoder";
        return null;
      }
      // Check hardware GPU decode first (sub-ms GPU->OffscreenCanvas blit, 0-frame
      // delay with our SPS VUI max_num_reorder_frames=0 patch), and also record
      // whether software decode is available as an automatic zero-delay fallback.
      const [hw, sw] = await Promise.all([
        supportsAccel("prefer-hardware"),
        supportsAccel("prefer-software"),
      ]);
      this.h264SoftwareSupported = sw;
      const chosen: HardwareAcceleration | null = hw
        ? "prefer-hardware"
        : sw
          ? "prefer-software"
          : (await supportsAccel("no-preference"))
            ? "no-preference"
            : null;
      if (chosen) {
        this.h264Accel = chosen;
        this.h264Reason = `worker:${chosen}`;
        return chosen;
      }
      this.h264Reason = "worker:unsupported";
      return null;
    })();
    return this.h264Mode;
  }

  private sendJson(t: string, payload?: Record<string, unknown>) {
    if (this.socket?.readyState !== WebSocket.OPEN) return;
    const id = this.nextId++;
    this.socket.send(JSON.stringify(payload === undefined ? { t, id } : { t, id, payload }));
  }

  private ack(frameId: number) {
    if (this.socket?.readyState === WebSocket.OPEN) this.socket.send(`a,${frameId}`);
  }

  private requestKeyframe() {
    const now = performance.now();
    if (now - this.keyframeAt < KEYFRAME_REQUEST_MS) return;
    this.keyframeAt = now;
    if (this.socket?.readyState === WebSocket.OPEN) this.socket.send("kf");
  }

  private resetDecoder() {
    if (this.decoder) {
      try {
        this.decoder.close();
      } catch {
        /* ignore */
      }
      this.decoder = null;
    }
    this.decoderCodec = "";
    this.decoderWidth = 0;
    this.decoderHeight = 0;
    this.decoderFramesIn = 0;
    this.decoderFramesOut = 0;
    this.firstFrameInAt = 0;
    this.waitingForKeyframe = true;
    // Drain server inflight accounting for any frames discarded on decoder reset.
    if (this.videoMeta.size > 0) {
      let maxId = 0;
      for (const meta of this.videoMeta.values()) {
        if (meta.frameId > maxId) maxId = meta.frameId;
      }
      if (maxId > 0) this.ack(maxId);
    }
    this.videoMeta.clear();
  }

  private paint(source: CanvasImageSource, width: number, height: number): boolean {
    if (!this.context) return false;
    if (this.canvas.width !== width) this.canvas.width = width;
    if (this.canvas.height !== height) this.canvas.height = height;
    this.context.drawImage(source, 0, 0);
    return true;
  }

  private notePresented(header: FrameHeader) {
    const geometry: PresentedGeometry = {
      geometryEpoch: header.geometryEpoch,
      cssWidth: header.cssWidth,
      cssHeight: header.cssHeight,
      pixelWidth: header.pixelWidth,
      pixelHeight: header.pixelHeight,
    };
    const changed =
      !this.presented ||
      this.presented.geometryEpoch !== geometry.geometryEpoch ||
      this.presented.cssWidth !== geometry.cssWidth ||
      this.presented.cssHeight !== geometry.cssHeight ||
      this.presented.pixelWidth !== geometry.pixelWidth ||
      this.presented.pixelHeight !== geometry.pixelHeight;
    this.presented = geometry;
    if (this.pendingGeometry !== null && geometry.geometryEpoch >= this.pendingGeometry) {
      this.pendingGeometry = null;
      this.callbacks.paused(false);
    }
    if (changed) this.callbacks.presented(geometry);
    if (!this.live) {
      this.live = true;
      this.attempts = 0;
      clearTimeout(this.firstFrameTimer);
      this.firstFrameTimer = undefined;
      this.callbacks.state("live");
    }
  }

  private ensureDecoder(codec: string, width: number, height: number): VideoDecoder | null {
    if (
      this.decoder &&
      this.decoder.state === "configured" &&
      this.decoderCodec === codec &&
      this.decoderWidth === width &&
      this.decoderHeight === height &&
      this.decoder.decodeQueueSize <= 16
    ) {
      return this.decoder;
    }
    this.resetDecoder();
    try {
      const instance = new VideoDecoder({
        output: (frame) => {
          this.decoderFramesOut += 1;
          const meta = this.videoMeta.get(frame.timestamp);
          if (meta) {
            this.videoMeta.delete(frame.timestamp);
            if (this.videoMeta.size > 64) {
              for (const key of this.videoMeta.keys()) {
                if (key < frame.timestamp) this.videoMeta.delete(key);
              }
            }
          }
          try {
            if (this.paint(frame, frame.displayWidth, frame.displayHeight) && meta) {
              this.decodeErrors = 0;
              this.notePresented(meta);
            }
          } finally {
            frame.close();
          }
          if (meta) this.ack(meta.frameId);
        },
        error: (err) => {
          this.resetDecoder();
          this.decodeErrors += 1;
          if (this.h264Accel !== "prefer-software" && this.h264SoftwareSupported) {
            // If the GPU decoder rejects the stream, immediately retry on software SIMD H.264.
            this.h264Accel = "prefer-software";
            this.h264Reason = "worker:sw-after-hw-error";
            this.requestKeyframe();
            return;
          }
          if (this.decodeErrors >= 3) {
            // Automatic fallback to JPEG so unsupported/broken H.264 decoders never brick the viewer.
            this.h264Disabled = true;
            this.h264Mode = null;
            this.h264Reason = `worker:decode-error:${err?.name ?? "unknown"}`;
            this.sendJson("hello", { ...this.display, h264: false, h264Reason: this.h264Reason });
            return;
          }
          this.requestKeyframe();
        },
      });
      instance.configure({
        codec,
        optimizeForLatency: true,
        hardwareAcceleration: this.h264Accel,
      });
      this.decoder = instance;
      this.decoderCodec = codec;
      this.decoderWidth = width;
      this.decoderHeight = height;
      return instance;
    } catch {
      this.resetDecoder();
      return null;
    }
  }

  private decodeH264(header: FrameHeader, payload: Uint8Array) {
    const isKey = (header.flags & FLAG_KEYFRAME) !== 0;
    if (this.waitingForKeyframe && !isKey) {
      this.ack(header.frameId);
      this.requestKeyframe();
      return;
    }
    const codec = isKey ? parseAvcCodec(payload) : this.decoderCodec;
    const active = this.ensureDecoder(
      codec || "avc1.42c01f",
      header.pixelWidth,
      header.pixelHeight,
    );
    if (!active) {
      this.ack(header.frameId);
      this.waitingForKeyframe = true;
      this.requestKeyframe();
      return;
    }
    // Clear `waitingForKeyframe` AFTER `ensureDecoder` (which calls `resetDecoder` on init/resize).
    if (isKey) this.waitingForKeyframe = false;
    // Self-healing zero-delay guard: if a hardware driver still buffers frames
    // despite our SPS VUI max_num_reorder_frames=0 header, switch to software
    // SIMD H.264 decode so the viewer stays at 0-frame delay. Require both >=4
    // queued inputs and >=200ms elapsed since the first input so synchronous
    // WebSocket bursts never falsely demote GPU decode before its first callback.
    if (
      this.h264Accel !== "prefer-software" &&
      this.h264SoftwareSupported &&
      this.decoderFramesIn >= 4 &&
      this.decoderFramesOut === 0 &&
      this.firstFrameInAt > 0 &&
      performance.now() - this.firstFrameInAt >= 200
    ) {
      this.h264Accel = "prefer-software";
      this.h264Reason = "worker:sw-after-hw-buffer";
      this.resetDecoder();
      this.requestKeyframe();
      return;
    }
    const timestamp = header.frameId * FRAME_TIMESTAMP_US;
    this.videoMeta.set(timestamp, header);
    if (this.decoderFramesIn === 0) this.firstFrameInAt = performance.now();
    this.decoderFramesIn += 1;
    try {
      active.decode(
        new EncodedVideoChunk({ type: isKey ? "key" : "delta", timestamp, data: payload }),
      );
    } catch {
      this.videoMeta.delete(timestamp);
      this.resetDecoder();
      this.requestKeyframe();
    }
  }

  private async pumpImages() {
    if (this.decodingImage) return;
    this.decodingImage = true;
    try {
      while (this.pendingImage) {
        const next = this.pendingImage;
        this.pendingImage = null;
        const mime = next.header.frameType === BIN_PNG ? "image/png" : "image/jpeg";
        let bitmap: ImageBitmap;
        try {
          bitmap = await createImageBitmap(new Blob([next.payload], { type: mime }));
        } catch {
          continue;
        }
        try {
          if (!this.pendingImage && this.paint(bitmap, bitmap.width, bitmap.height)) {
            this.notePresented(next.header);
          }
        } finally {
          bitmap.close();
        }
        // Ack JPEG fallback frames for flow control; exact-detail PNGs are out-of-band.
        if (next.header.frameType === BIN_JPEG) this.ack(next.header.frameId);
      }
    } finally {
      this.decodingImage = false;
    }
  }

  private onBinary(buffer: ArrayBuffer) {
    const header = parseFrameHeader(buffer);
    if (!header) return;
    const payload = new Uint8Array(buffer, VIEWER_HEADER_BYTES);
    if (header.frameType === BIN_H264 && this.enableH264) {
      this.decodeH264(header, payload);
      return;
    }
    if (header.frameType !== BIN_JPEG && header.frameType !== BIN_PNG) return;
    // Zero-copy view over the incoming ArrayBuffer for Blob/createImageBitmap.
    this.pendingImage = { header, payload };
    void this.pumpImages();
  }

  private onText(raw: string) {
    let message: Record<string, unknown>;
    try {
      message = JSON.parse(raw) as Record<string, unknown>;
    } catch {
      return;
    }
    const payload = message.payload as Record<string, unknown> | undefined;
    switch (message.t) {
      case "hello": {
        if (isInputOwner(message.inputOwner)) this.callbacks.owner(message.inputOwner);
        const capture = message.capture as Record<string, unknown> | null | undefined;
        if (typeof capture?.reducedDetail === "boolean")
          this.callbacks.detail(capture.reducedDetail);
        return;
      }
      case "geometry": {
        const epoch = typeof payload?.geometryEpoch === "number" ? payload.geometryEpoch : null;
        if (epoch !== null && this.presented && epoch !== this.presented.geometryEpoch) {
          this.pendingGeometry = epoch;
          this.callbacks.paused(true);
        }
        if (typeof payload?.reducedDetail === "boolean")
          this.callbacks.detail(payload.reducedDetail);
        return;
      }
      case "owner":
        if (isInputOwner(message.owner)) this.callbacks.owner(message.owner);
        return;
      case "inputComplete": {
        if (!payload) return;
        if (payload.ok) {
          const result = payload.result as Record<string, unknown> | undefined;
          this.callbacks.input({
            ok: true,
            viewport: result?.viewport as BrowserViewport | undefined,
            clipboardText:
              typeof result?.clipboardText === "string" ? result.clipboardText : undefined,
          });
        } else {
          const err = payload.error as Record<string, unknown> | undefined;
          this.callbacks.input({
            ok: false,
            code: typeof err?.code === "string" ? err.code : undefined,
            message: typeof err?.message === "string" ? err.message : undefined,
          });
        }
        return;
      }
      case "focus": {
        const focus = payload?.focus as FocusRect | null | undefined;
        if (focus) this.callbacks.focus(focus);
        return;
      }
      case "control":
        this.callbacks.control((payload?.control as BrowserControl | null | undefined) ?? null);
        return;
      case "error":
        this.callbacks.input({
          ok: false,
          code: typeof payload?.code === "string" ? payload.code : undefined,
          message: typeof payload?.message === "string" ? payload.message : undefined,
        });
        return;
      case "closed":
        if (message.reason === "tab_closed" || message.reason === "scope_revoked") {
          this.teardownSocket();
          this.url = null;
          this.callbacks.terminal();
        }
        return;
    }
  }

  private teardownSocket() {
    clearTimeout(this.retryTimer);
    clearTimeout(this.firstFrameTimer);
    this.retryTimer = undefined;
    this.firstFrameTimer = undefined;
    if (this.socket) {
      this.socket.onopen = null;
      this.socket.onmessage = null;
      this.socket.onclose = null;
      this.socket.onerror = null;
      try {
        this.socket.close();
      } catch {
        /* ignore */
      }
      this.socket = null;
    }
    this.live = false;
    this.resetDecoder();
    this.pendingImage = null;
  }

  private openSocket() {
    if (!this.url) return;
    this.teardownSocket();
    this.callbacks.state(this.attempts === 0 ? "connecting" : "reconnecting");
    const ws = new WebSocket(this.url);
    ws.binaryType = "arraybuffer";
    this.socket = ws;
    ws.onopen = () => {
      if (this.socket !== ws) return;
      void this.detectH264().then((accel) => {
        if (this.socket !== ws || ws.readyState !== WebSocket.OPEN) return;
        this.sendJson("hello", {
          ...this.display,
          h264: accel !== null,
          h264Reason: this.h264Reason,
        });
        if (this.exact) this.sendJson("exactDetail", { enabled: true });
      });
    };
    ws.onmessage = (event) => {
      if (this.socket !== ws) return;
      if (typeof event.data === "string") this.onText(event.data);
      else if (event.data instanceof ArrayBuffer) this.onBinary(event.data);
    };
    ws.onclose = (event) => {
      if (this.socket !== ws) return;
      this.socket = null;
      clearTimeout(this.firstFrameTimer);
      this.firstFrameTimer = undefined;
      this.live = false;
      this.resetDecoder();
      if (!this.url) return;
      if (event.code === TAB_CLOSED || event.code === SCOPE_REVOKED) {
        this.url = null;
        this.callbacks.terminal();
        return;
      }
      this.attempts += 1;
      if (this.attempts > MAX_ATTEMPTS) {
        this.callbacks.state("offline");
        return;
      }
      this.inputSeq = 0;
      this.pendingGeometry = null;
      this.callbacks.paused(false);
      this.callbacks.state("reconnecting");
      this.retryTimer = setTimeout(() => this.openSocket(), backoff(this.attempts - 1));
    };
    ws.onerror = () => ws.close();
    this.firstFrameTimer = setTimeout(() => {
      if (this.socket === ws && !this.live) ws.close();
    }, FIRST_FRAME_MS);
  }
}
