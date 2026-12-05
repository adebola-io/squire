"use strict";

// Internal, host-only viewer protocol. No CDP endpoint or arbitrary method is
// exposed to the web client. Tabs/contexts remain owned by SharedBrowser.
//
// One persistent CaptureCoordinator per viewed tab owns a single long-lived
// capture CDP session (no settle/motion session teardown thrashing) and sends
// encoded JPEG/PNG source frames to Rust over the binary media channel
// (browser-media.cjs). Rust performs native H.264 video encoding, congestion
// control, and paintover sharpening. One TabInput per viewed tab owns a
// separate long-lived input CDP session, the human input lease, and held-state
// release.
const { AsyncLocalStorage } = require("node:async_hooks");
const { performance } = require("node:perf_hooks");
const { MediaChannel, budget, MAX_IMAGE } = require("./browser-media.cjs");

const MAX_VIEWERS = 16;
const MAX_CAPTURES = 8;
const U32 = 0xffffffff;

/** The links a page names its icon with, in the order Chrome prefers them. */
const FAVICON_LINKS =
  'link[rel~="icon" i], link[rel="shortcut icon" i], link[rel="apple-touch-icon" i]';
const MAX_FAVICON_BYTES = 64 * 1024;
const FAVICON_TIMEOUT_MS = 3000;
const MAX_FAVICONS = 256;

const DEFAULT_MAX_WIDTH = 1440;
const DEFAULT_MAX_HEIGHT = 900;
const DEFAULT_QUALITY = 82;
const RESTART_COOLDOWN_MS = 1500;
const STOP_DEADLINE_MS = 1000;
const SCREENSHOT_DEADLINE_MS = 2000;
const ASPECT_TOLERANCE = 0.02;

/** Tabs whose capture is suspended by the current async operation. */
const SUSPENDED = new AsyncLocalStorage();

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
function withTimeout(promise, ms, code = "timeout") {
  let timer;
  return Promise.race([
    promise,
    new Promise((_, reject) => {
      timer = setTimeout(() => reject(Object.assign(new Error(code), { code })), ms);
    }),
  ]).finally(() => clearTimeout(timer));
}
function typed(code, message = code) {
  return Object.assign(new Error(message), { code });
}

/** Read JPEG SOF dimensions without full decode. */
function jpegDimensions(bytes) {
  const header = bytes.subarray(0, 64 * 1024);
  if (header.length < 4 || header[0] !== 0xff || header[1] !== 0xd8) return null;
  let offset = 2;
  while (offset + 9 < header.length) {
    if (header[offset] !== 0xff) return null;
    while (header[offset] === 0xff) offset++;
    const marker = header[offset++];
    if (marker === 0xd9 || marker === 0xda) return null;
    if (marker === 0x01 || (marker >= 0xd0 && marker <= 0xd7)) continue;
    if (offset + 2 > header.length) return null;
    const length = header.readUInt16BE(offset);
    if (length < 2 || offset + length > header.length) return null;
    if (marker >= 0xc0 && marker <= 0xcf && ![0xc4, 0xc8, 0xcc].includes(marker)) {
      if (length < 7) return null;
      return { height: header.readUInt16BE(offset + 3), width: header.readUInt16BE(offset + 5) };
    }
    offset += length;
  }
  return null;
}

const PNG_SIGNATURE = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
function pngDimensions(bytes) {
  if (bytes.length < 24 || !bytes.subarray(0, 8).equals(PNG_SIGNATURE)) return null;
  if (bytes.toString("latin1", 12, 16) !== "IHDR") return null;
  return { width: bytes.readUInt32BE(16), height: bytes.readUInt32BE(20) };
}

const IS_MAC = process.platform === "darwin";
const MAX_CLIPBOARD_CHARS = 256 * 1024;

const SPECIAL_KEYS = Object.assign(Object.create(null), {
  Backspace: { code: "Backspace", keyCode: 8 },
  Tab: { code: "Tab", keyCode: 9 },
  Enter: { code: "Enter", keyCode: 13, text: "\r" },
  Escape: { code: "Escape", keyCode: 27 },
  Space: { key: " ", code: "Space", keyCode: 32, text: " " },
  " ": { key: " ", code: "Space", keyCode: 32, text: " " },
  PageUp: { code: "PageUp", keyCode: 33 },
  PageDown: { code: "PageDown", keyCode: 34 },
  End: { code: "End", keyCode: 35 },
  Home: { code: "Home", keyCode: 36 },
  ArrowLeft: { code: "ArrowLeft", keyCode: 37 },
  ArrowUp: { code: "ArrowUp", keyCode: 38 },
  ArrowRight: { code: "ArrowRight", keyCode: 39 },
  ArrowDown: { code: "ArrowDown", keyCode: 40 },
  Insert: { code: "Insert", keyCode: 45 },
  Delete: { code: "Delete", keyCode: 46 },
});
for (let i = 1; i <= 12; i++) SPECIAL_KEYS[`F${i}`] = { code: `F${i}`, keyCode: 111 + i };
const MODIFIER_KEYS = Object.assign(Object.create(null), {
  Shift: { code: "ShiftLeft", keyCode: 16 },
  Control: { code: "ControlLeft", keyCode: 17 },
  Alt: { code: "AltLeft", keyCode: 18 },
  Meta: { code: "MetaLeft", keyCode: 91 },
});
const CONTROL_KINDS = new Set([
  "select",
  "date",
  "time",
  "datetime-local",
  "month",
  "week",
  "color",
]);
const BUTTONS = { left: 1, right: 2, middle: 4, back: 8, forward: 16 };
const MOTION_TYPES = new Set(["pointerMove", "wheel"]);
const DISCRETE_TYPES = new Set([
  "pointerDown",
  "pointerUp",
  "keyDown",
  "keyUp",
  "key",
  "text",
  "composition",
  "clipboard",
  "control",
  "click",
  "back",
  "forward",
  "reload",
  "resize",
]);
const NAV_METHODS = { back: "goBack", forward: "goForward", reload: "reload" };
const MAX_DISCRETE_QUEUE = 64;
const LEASE_MS = 30_000;
const FOCUS_DEADLINE_MS = 150;
const CONTROL_DEADLINE_MS = 250;
const FOCUSABLE =
  'input:not([type="file"]):not([type="button"]):not([type="checkbox"]):not([type="radio"]):not([type="color"]), textarea, [contenteditable="true"]';

const isSingleChar = (value) => typeof value === "string" && [...value].length === 1;
const PUNCTUATION = Object.fromEntries(
  [
    [";:", 186],
    ["=+", 187],
    [",<", 188],
    ["-_", 189],
    [".>", 190],
    ["/?", 191],
    ["`~", 192],
    ["[{", 219],
    ["\\|", 220],
    ["]}", 221],
    ["'\"", 222],
  ].flatMap(([chars, code]) => [...chars].map((ch) => [ch, code])),
);

function virtualKeyCodeForChar(ch) {
  const code = ch.toUpperCase().charCodeAt(0);
  return (code >= 65 && code <= 90) || (code >= 48 && code <= 57) ? code : (PUNCTUATION[ch] ?? 0);
}

function defaultCodeForChar(ch) {
  const upper = ch.toUpperCase();
  const code = upper.charCodeAt(0);
  if (code >= 65 && code <= 90) return `Key${upper}`;
  if (code >= 48 && code <= 57) return `Digit${upper}`;
  return "";
}

/** Resolves a viewer key event into CDP Input.dispatchKeyEvent parameters,
 * normalizing primary shortcuts (Cmd on macOS <-> Ctrl on Linux/Windows) and
 * attaching Blink editing commands matching the client's platform conventions. */
function resolveKeyDispatch(input) {
  const rawKey = input.key;
  const special = Object.hasOwn(SPECIAL_KEYS, rawKey)
    ? SPECIAL_KEYS[rawKey]
    : Object.hasOwn(MODIFIER_KEYS, rawKey)
      ? MODIFIER_KEYS[rawKey]
      : null;
  const key = special?.key ?? rawKey;
  const code =
    typeof input.code === "string" && input.code.length > 0
      ? input.code
      : (special?.code ?? defaultCodeForChar(key));
  const keyCode = special?.keyCode ?? virtualKeyCodeForChar(key);
  const rawModifiers = input.modifiers ?? 0;
  // Translate the client's primary shortcut modifier to the target Chromium host OS.
  const modifiers = input.primary === true ? (rawModifiers & ~6) | (IS_MAC ? 4 : 2) : rawModifiers;
  const alt = (rawModifiers & 1) !== 0;
  const shift = (rawModifiers & 8) !== 0;
  const primary =
    input.primary === true || (IS_MAC ? (rawModifiers & 4) !== 0 : (rawModifiers & 2) !== 0);
  // Respect client OS editing semantics: Mac uses Cmd for line/doc & Option for word;
  // Windows/Linux uses Ctrl for word & Ctrl+Home/End for doc (never Alt+Arrow).
  const macClient =
    typeof input.mac === "boolean"
      ? input.mac
      : input.primary === true
        ? (rawModifiers & 4) !== 0
        : IS_MAC;
  const lower = key.toLowerCase();
  const select = (cmd) => (shift ? `${cmd}AndModifySelection` : cmd);
  const wordMod = macClient ? alt && !primary : primary && !alt;
  let cmd;
  if (primary && !alt) {
    cmd =
      (!shift &&
        { a: "selectAll", c: "copy", x: "cut", v: "paste", z: "undo", y: "redo" }[lower]) ||
      (shift && lower === "z" && "redo") ||
      (macClient
        ? {
            Backspace: "deleteToBeginningOfLine",
            Delete: "deleteToEndOfLine",
            ArrowLeft: select("moveToBeginningOfLine"),
            ArrowRight: select("moveToEndOfLine"),
            ArrowUp: select("moveToBeginningOfDocument"),
            ArrowDown: select("moveToEndOfDocument"),
          }[key]
        : {
            Home: select("moveToBeginningOfDocument"),
            End: select("moveToEndOfDocument"),
          }[key]);
  }
  if (!cmd && wordMod) {
    cmd = {
      Backspace: "deleteWordBackward",
      Delete: "deleteWordForward",
      ArrowLeft: select("moveWordBackward"),
      ArrowRight: select("moveWordForward"),
    }[key];
  }
  const commands = cmd ? [cmd] : [];
  const text =
    (modifiers & (1 | 2 | 4)) === 0
      ? (special?.text ?? (isSingleChar(key) ? key : undefined))
      : undefined;
  return { key, code, keyCode, modifiers, commands, text };
}

const finite = (value) => typeof value === "number" && Number.isFinite(value);
const intIn = (value, min, max) => Number.isInteger(value) && value >= min && value <= max;

/** One per viewed tab: ordered human input on its own CDP session. */
class TabInput {
  constructor(viewer, record) {
    this.viewer = viewer;
    this.record = record;
    this.tab = record.tab;
    this.queue = [];
    this.running = null;
    this.cdp = null;
    this.cdpTask = null;
    this.buttons = new Set();
    this.keys = new Map();
    this.position = { x: 0, y: 0 };
    this.owner = null;
    this.ownerAt = 0;
    this.sequences = new Map();
    this.focusToken = 0;
    this.interceptedControlButton = null;
    this.controlOpen = false;
    this.closed = false;
  }
  session() {
    this.cdpTask ??= this.record.page
      .context()
      .newCDPSession(this.record.page)
      .then((session) => {
        if (this.closed) {
          session.detach().catch(() => {});
          throw typed("stream_inactive", "Stream is not active.");
        }
        this.cdp = session;
        return session;
      })
      .catch((error) => {
        this.cdpTask = null;
        throw error;
      });
    return this.cdpTask;
  }
  validate(input) {
    const check = (ok, msg) => {
      if (!ok) throw typed("invalid_input", msg);
    };
    const type = input?.type;
    check(
      typeof type === "string" && (MOTION_TYPES.has(type) || DISCRETE_TYPES.has(type)),
      "Unsupported browser input.",
    );
    if (["pointerMove", "pointerDown", "pointerUp", "click", "wheel"].includes(type))
      check(finite(input.x) && finite(input.y), "Invalid pointer coordinates.");
    if ("modifiers" in input) check(intIn(input.modifiers, 0, 15), "Invalid modifiers.");
    if (type === "pointerDown" || type === "pointerUp")
      check(input.button in BUTTONS, "Invalid pointer button.");
    if ("clickCount" in input) check(intIn(input.clickCount, 1, 3), "Invalid click count.");
    if (type === "wheel")
      check(
        [input.dx, input.dy].every((n) => finite(n) && Math.abs(n) <= 3000),
        "Invalid scroll.",
      );
    if (type === "key" || type === "keyDown" || type === "keyUp")
      check(
        Object.hasOwn(SPECIAL_KEYS, input.key) ||
          (type !== "key" && Object.hasOwn(MODIFIER_KEYS, input.key)) ||
          isSingleChar(input.key),
        "Unsupported key.",
      );
    if ("code" in input)
      check(typeof input.code === "string" && input.code.length <= 32, "Invalid key code.");
    if ("primary" in input) check(typeof input.primary === "boolean", "Invalid primary flag.");
    if ("mac" in input) check(typeof input.mac === "boolean", "Invalid mac flag.");
    if (type === "clipboard")
      check(input.op === "copy" || input.op === "cut", "Invalid clipboard operation.");
    if (type === "control") {
      check(
        typeof input.controlId === "string" &&
          input.controlId.length >= 1 &&
          input.controlId.length <= 64 &&
          CONTROL_KINDS.has(input.kind),
        "Invalid browser control.",
      );
      if (input.kind === "select")
        check(intIn(input.selectedIndex, 0, 10_000), "Invalid select option.");
      else
        check(
          typeof input.value === "string" && input.value.length <= 128,
          "Invalid control value.",
        );
    }
    if (type === "text" || type === "composition")
      check(typeof input.text === "string" && input.text.length <= 4096, "Text is too large.");
    if (type === "resize")
      check(
        intIn(input.width, 240, 3840) && intIn(input.height, 240, 3840),
        "Viewport must be between 240 and 3840 CSS pixels.",
      );
  }
  admit({ viewer, correlation, inputSeq, geometryEpoch, input }) {
    if (this.closed) throw typed("stream_inactive", "Stream is not active.");
    this.validate(input);
    if (inputSeq !== undefined) {
      if (!intIn(inputSeq, 0, U32) || inputSeq <= (this.sequences.get(viewer) ?? -1))
        throw typed("input_order", "Input arrived out of order.");
      this.sequences.set(viewer, inputSeq);
    }
    if (geometryEpoch !== undefined && !intIn(geometryEpoch, 0, U32))
      throw typed("invalid_input", "Invalid geometry epoch.");
    this.claim(viewer, false);
    const motion = MOTION_TYPES.has(input.type);
    if (this.record.exclusive > 0) {
      if (!motion) throw typed("tab_busy", "The agent is using this tab.");
      return { admitted: true, dropped: true };
    }
    const item = { viewer, correlation, inputSeq, geometryEpoch, input, motion };
    const last = this.queue[this.queue.length - 1];
    if (motion && last?.motion && this.sameSegment(last, item)) {
      if (input.type === "wheel") {
        const limit = (n) => Math.max(-3000, Math.min(3000, n));
        item.input = {
          ...input,
          dx: limit(last.input.dx + input.dx),
          dy: limit(last.input.dy + input.dy),
        };
      }
      this.queue.pop();
      this.complete(last, { ok: true, result: { coalesced: true } });
    } else if (
      !motion &&
      this.queue.filter((entry) => !entry.motion).length >= MAX_DISCRETE_QUEUE
    ) {
      for (const entry of this.queue.splice(0))
        if (!entry.internal)
          this.complete(entry, this.failure("input_busy", "Browser input is busy."));
      this.queue.push({ internal: "release" });
      this.pump();
      throw typed("input_busy", "Browser input is busy.");
    }
    this.queue.push(item);
    this.viewer.captures.get(this.tab)?.noteActivity?.();
    this.pump();
    return { admitted: true };
  }
  sameSegment(a, b) {
    return (
      a.viewer === b.viewer &&
      a.input.type === b.input.type &&
      a.geometryEpoch === b.geometryEpoch &&
      (a.input.modifiers ?? 0) === (b.input.modifiers ?? 0) &&
      (a.input.buttons ?? 0) === (b.input.buttons ?? 0)
    );
  }
  claim(viewer, explicit) {
    const now = Date.now();
    if (this.owner === viewer) {
      this.ownerAt = now;
      return;
    }
    if (this.owner && !explicit && now - this.ownerAt < LEASE_MS)
      throw typed("input_owned", "Another viewer is controlling this tab.");
    const previous = this.owner;
    this.owner = viewer;
    this.ownerAt = now;
    if (previous) this.drop(previous);
    this.viewer.emit({ event: "viewer_input_owner", tab: this.tab, owner: viewer });
  }
  leave(viewer) {
    this.sequences.delete(viewer);
    if (this.owner !== viewer) return;
    this.owner = null;
    this.drop(viewer);
    this.viewer.emit({ event: "viewer_input_owner", tab: this.tab, owner: null });
  }
  drop(viewer) {
    this.queue = this.queue.filter((entry) => {
      if (entry.internal || entry.viewer !== viewer) return true;
      this.complete(
        entry,
        this.failure("input_transferred", "Input control moved to another viewer."),
      );
      return false;
    });
    this.queue.unshift({ internal: "release" });
    this.pump();
  }
  async interrupt() {
    for (const entry of this.queue.splice(0)) {
      if (entry.internal) continue;
      this.complete(
        entry,
        entry.motion
          ? { ok: true, result: { dropped: true } }
          : this.failure("tab_busy", "The agent is using this tab."),
      );
    }
    if (this.running) await withTimeout(this.running, 2000).catch(() => {});
    await this.releaseHeld();
  }
  failure(code, message) {
    return { ok: false, error: { code, message } };
  }
  pump() {
    if (this.running || this.closed) return;
    const item = this.queue.shift();
    if (!item) return;
    this.running = this.run(item).finally(() => {
      this.running = null;
      this.pump();
    });
  }
  async run(item) {
    if (item.internal === "release") {
      await this.releaseHeld();
      return;
    }
    const capture = this.viewer.captures.get(this.tab);
    if (capture?.critical) await capture.critical.catch(() => {});
    const started = performance.now();
    try {
      const result = await this.dispatch(item);
      this.complete(item, {
        ok: true,
        result,
        dispatchMs: Math.round(performance.now() - started),
      });
    } catch (error) {
      this.complete(
        item,
        this.failure(
          error?.code && typeof error.code === "string" ? error.code : "input_failed",
          error?.code
            ? error.message
            : "Action unavailable. The page or viewport may have changed.",
        ),
      );
    }
  }
  complete(item, outcome) {
    if (item.correlation === undefined) return;
    this.viewer.emit({
      event: "viewer_input_complete",
      viewer: item.viewer,
      id: item.correlation,
      inputSeq: item.inputSeq,
      ok: outcome.ok,
      ...(outcome.ok ? { result: outcome.result ?? {} } : { error: outcome.error }),
      ...(outcome.dispatchMs !== undefined ? { dispatchMs: outcome.dispatchMs } : {}),
    });
  }
  point(item) {
    const { input } = item;
    const capture = this.viewer.captures.get(this.tab);
    if (!capture?.geometry)
      throw typed("stale_geometry", "Viewport changed. Retry after the next frame.");
    if (item.geometryEpoch !== undefined && capture.geometryEpoch !== item.geometryEpoch)
      throw typed("stale_geometry", "Viewport changed. Retry after the next frame.");
    const { cssWidth: width, cssHeight: height } = capture.geometry;
    if (input.x < 0 || input.y < 0 || input.x >= width || input.y >= height)
      throw typed("invalid_input", "Invalid pointer coordinates.");
    return { x: input.x, y: input.y };
  }
  mask() {
    let mask = 0;
    for (const button of this.buttons) mask |= BUTTONS[button];
    return mask;
  }
  async interceptControl(item, p) {
    const probed = await this.probeControl({ mode: "point", x: p.x, y: p.y });
    if (probed?.control) {
      this.emitControl(item, probed.control);
      return Boolean(probed.intercept);
    }
    if (this.controlOpen) this.emitControl(item, null);
    return false;
  }
  async openFocusedSelect(item) {
    const active = (await this.probeControl({ mode: "focusedSelect", x: 0, y: 0 }))?.control;
    if (!active) return false;
    this.emitControl(item, active);
    return true;
  }
  async dispatch(item) {
    const { input } = item;
    const page = this.record.page;
    if (this.record.exclusive > 0) {
      if (item.motion) return { dropped: true };
      throw typed("tab_busy", "The agent is using this tab.");
    }
    const modifiers = input.modifiers ?? 0;
    switch (input.type) {
      case "pointerMove": {
        const p = this.point(item);
        const cdp = await this.session();
        this.position = p;
        await cdp.send("Input.dispatchMouseEvent", {
          type: "mouseMoved",
          ...p,
          button: [...this.buttons][0] ?? "none",
          buttons: this.mask(),
          modifiers,
        });
        return {};
      }
      case "pointerDown":
      case "pointerUp": {
        const p = this.point(item);
        const cdp = await this.session();
        this.position = p;
        const down = input.type === "pointerDown";
        if (down && input.button === "left") {
          if (await this.interceptControl(item, p)) {
            this.interceptedControlButton = "left";
            return {};
          }
        } else if (!down && this.interceptedControlButton === input.button) {
          this.interceptedControlButton = null;
          return {};
        }
        if (down) this.buttons.add(input.button);
        else this.buttons.delete(input.button);
        await cdp.send("Input.dispatchMouseEvent", {
          type: down ? "mousePressed" : "mouseReleased",
          ...p,
          button: input.button,
          buttons: this.mask(),
          clickCount: input.clickCount ?? 1,
          modifiers,
        });
        return !down && input.button === "left" ? this.focus(item) : {};
      }
      case "click": {
        const p = this.point(item);
        const cdp = await this.session();
        this.position = p;
        if (await this.interceptControl(item, p)) return {};
        for (const type of ["mousePressed", "mouseReleased"])
          await cdp.send("Input.dispatchMouseEvent", {
            type,
            ...p,
            button: "left",
            buttons: type === "mousePressed" ? 1 : 0,
            clickCount: 1,
            modifiers,
          });
        return this.focus(item);
      }
      case "wheel": {
        const p = this.point(item);
        await (
          await this.session()
        ).send("Input.dispatchMouseEvent", {
          type: "mouseWheel",
          ...p,
          deltaX: input.dx,
          deltaY: input.dy,
          modifiers,
        });
        return {};
      }
      case "keyDown":
      case "keyUp": {
        const cdp = await this.session();
        const spec = resolveKeyDispatch(input);
        const down = input.type === "keyDown";
        if (down) this.keys.set(`${spec.code}:${spec.key}`, spec);
        else this.keys.delete(`${spec.code}:${spec.key}`);
        await this.dispatchKey(cdp, spec, !down);
        return {};
      }
      case "key": {
        const cdp = await this.session();
        const spec = resolveKeyDispatch(input);
        // Opening a focused native <select> via keyboard (Space / Enter / Alt+ArrowDown).
        if (
          (spec.key === " " ||
            spec.key === "Enter" ||
            (spec.key === "ArrowDown" && (spec.modifiers & 1) !== 0)) &&
          (await this.openFocusedSelect(item))
        )
          return {};
        await this.dispatchKey(cdp, spec, false);
        await this.dispatchKey(cdp, spec, true);
        return {};
      }
      case "clipboard": {
        const cdp = await this.session();
        const clipboardText = await this.readSelectionText();
        const spec = resolveKeyDispatch({
          key: input.op === "cut" ? "x" : "c",
          code: input.op === "cut" ? "KeyX" : "KeyC",
          modifiers: IS_MAC ? 4 : 2,
          primary: true,
        });
        await this.dispatchKey(cdp, spec, false);
        await this.dispatchKey(cdp, spec, true);
        return { clipboardText };
      }
      case "control": {
        await this.applyControl(input);
        if (input.kind === "select") this.controlOpen = false;
        this.viewer.captures.get(this.tab)?.noteActivity?.();
        return {};
      }
      case "text":
      case "composition": {
        // Unmodified Space arrives via `text` (fieldInput/stage) to preserve IME composition;
        // if a native <select> is focused, open its control overlay instead of inserting text.
        if (input.type === "text" && input.text === " " && (await this.openFocusedSelect(item)))
          return {};
        await (await this.session()).send("Input.insertText", { text: input.text });
        return {};
      }
      case "resize":
        return this.viewer.resize(this.record, input);
      case "back":
      case "forward":
      case "reload":
        await page[NAV_METHODS[input.type]]({ waitUntil: "commit", timeout: 5000 });
        return {};
      default:
        throw typed("invalid_input", "Unsupported browser input.");
    }
  }
  focus(item) {
    const token = ++this.focusToken;
    const geometry = this.viewer.captures.get(this.tab)?.geometryEpoch;
    const lookup = withTimeout(
      this.record.page.evaluate((selector) => {
        const el = document.activeElement;
        if (!el || !el.matches(selector)) return null;
        const r = el.getBoundingClientRect();
        return { x: r.x, y: r.y, width: r.width, height: r.height };
      }, FOCUSABLE),
      FOCUS_DEADLINE_MS,
    ).catch(() => null);
    lookup.then((focus) => {
      if (
        this.closed ||
        token !== this.focusToken ||
        this.viewer.captures.get(this.tab)?.geometryEpoch !== geometry ||
        item.correlation === undefined
      )
        return;
      this.viewer.emit({
        event: "viewer_focus",
        viewer: item.viewer,
        id: item.correlation,
        inputSeq: item.inputSeq,
        focus,
      });
    });
    return {};
  }
  async dispatchKey(cdp, spec, up = false) {
    const payload = {
      type: up ? "keyUp" : spec.text !== undefined ? "keyDown" : "rawKeyDown",
      key: spec.key,
      code: spec.code,
      windowsVirtualKeyCode: spec.keyCode,
      nativeVirtualKeyCode: spec.keyCode,
      modifiers: spec.modifiers,
    };
    if (!up && spec.text !== undefined) {
      payload.text = spec.text;
      payload.unmodifiedText = spec.text;
    }
    if (!up && spec.commands.length > 0) payload.commands = spec.commands;
    await cdp.send("Input.dispatchKeyEvent", payload);
  }
  emitControl(item, control) {
    this.controlOpen = control !== null;
    this.viewer.emit({
      event: "viewer_control",
      viewer: item.viewer,
      id: item.correlation,
      inputSeq: item.inputSeq,
      control,
    });
  }
  async readSelectionText() {
    return withTimeout(
      this.record.page.evaluate((maxChars) => {
        const readFromDoc = (doc, win) => {
          let active = doc.activeElement;
          while (active && active.shadowRoot?.activeElement) {
            active = active.shadowRoot.activeElement;
          }
          if (active && active.tagName === "IFRAME") {
            try {
              if (active.contentDocument && active.contentWindow) {
                return readFromDoc(active.contentDocument, active.contentWindow);
              }
            } catch {
              /* cross-origin iframe */
            }
          }
          if (active && active.tagName === "INPUT") {
            if (String(active.type || "").toLowerCase() === "password") return "";
          }
          if (
            active &&
            (active.tagName === "TEXTAREA" || active.tagName === "INPUT") &&
            typeof active.selectionStart === "number" &&
            typeof active.selectionEnd === "number" &&
            active.selectionEnd > active.selectionStart
          ) {
            return String(active.value ?? "").slice(active.selectionStart, active.selectionEnd);
          }
          return String(win.getSelection?.()?.toString() ?? "");
        };
        const text = readFromDoc(document, window);
        return text.length > maxChars ? text.slice(0, maxChars) : text;
      }, MAX_CLIPBOARD_CHARS),
      CONTROL_DEADLINE_MS,
    ).catch(() => "");
  }
  async probeControl(params) {
    return withTimeout(
      this.record.page.evaluate(async ({ mode, x, y }) => {
        const STORE_KEY = Symbol.for("squire.viewerControls");
        const PICKER_TYPES = new Set(["date", "time", "datetime-local", "month", "week", "color"]);
        const registerControl = (el) => {
          let store = globalThis[STORE_KEY];
          if (!store) {
            store = { seq: 0, refs: new Map() };
            globalThis[STORE_KEY] = store;
          }
          if (store.refs.size > 32) {
            for (const [k, ref] of store.refs) {
              if (!ref.deref()) store.refs.delete(k);
            }
            while (store.refs.size > 32) {
              const first = store.refs.keys().next().value;
              store.refs.delete(first);
            }
          }
          const id = `ctl-${++store.seq}`;
          store.refs.set(id, new WeakRef(el));
          return id;
        };
        const extractSelect = (el, offsetX, offsetY) => {
          const r = el.getBoundingClientRect();
          const options = [];
          const list = el.options;
          const limit = Math.min(list.length, 500);
          for (let i = 0; i < limit; i++) {
            const opt = list[i];
            const parent = opt.parentElement;
            const group =
              parent && parent.tagName === "OPTGROUP" ? String(parent.label || "") : undefined;
            options.push({
              index: i,
              label: String(opt.label || opt.textContent || "").trim(),
              value: String(opt.value ?? ""),
              disabled: Boolean(
                opt.disabled || (parent?.tagName === "OPTGROUP" && parent.disabled),
              ),
              ...(group ? { group } : {}),
            });
          }
          return {
            controlId: registerControl(el),
            kind: "select",
            rect: { x: offsetX + r.x, y: offsetY + r.y, width: r.width, height: r.height },
            selectedIndex: el.selectedIndex,
            options,
          };
        };

        let doc = document;
        let offsetX = 0;
        let offsetY = 0;

        if (mode === "focusedSelect") {
          let el = doc.activeElement;
          for (let depth = 0; depth < 8 && el; depth++) {
            while (el && el.shadowRoot?.activeElement) el = el.shadowRoot.activeElement;
            if (el?.tagName === "IFRAME") {
              try {
                const r = el.getBoundingClientRect();
                offsetX += r.left;
                offsetY += r.top;
                doc = el.contentDocument;
                el = doc?.activeElement ?? null;
                continue;
              } catch {
                return null;
              }
            }
            break;
          }
          if (!el || el.tagName !== "SELECT" || el.disabled || el.multiple || (el.size || 1) > 1)
            return null;
          return { intercept: true, control: extractSelect(el, offsetX, offsetY) };
        }

        let localX = x;
        let localY = y;
        let target = null;
        for (let depth = 0; depth < 8; depth++) {
          let el = doc.elementFromPoint(localX, localY);
          while (el && el.shadowRoot) {
            const inner = el.shadowRoot.elementFromPoint(localX, localY);
            if (!inner || inner === el) break;
            el = inner;
          }
          if (!el) break;
          if (el.tagName === "IFRAME") {
            try {
              const childDoc = el.contentDocument;
              if (!childDoc) {
                target = el;
                break;
              }
              const r = el.getBoundingClientRect();
              offsetX += r.left;
              offsetY += r.top;
              localX -= r.left;
              localY -= r.top;
              doc = childDoc;
              continue;
            } catch {
              target = el;
              break;
            }
          }
          target = el;
          break;
        }
        if (!target) return null;
        let controlEl = target.closest?.("select, input, label") ?? target;
        let viaLabel = false;
        if (controlEl.tagName === "LABEL" && controlEl.control) {
          controlEl = controlEl.control;
          viaLabel = true;
        }
        if (controlEl.tagName === "SELECT") {
          if (controlEl.disabled || controlEl.multiple || (controlEl.size || 1) > 1) return null;
          controlEl.focus?.({ preventScroll: true });
          // Let lazy-populated <select> handlers run without triggering an OS popup.
          controlEl.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, cancelable: true }));
          controlEl.dispatchEvent(new MouseEvent("mouseup", { bubbles: true, cancelable: true }));
          controlEl.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
          await Promise.resolve();
          return { intercept: true, control: extractSelect(controlEl, offsetX, offsetY) };
        }
        if (controlEl.tagName === "INPUT") {
          const kind = String(controlEl.type || "").toLowerCase();
          if (!PICKER_TYPES.has(kind) || controlEl.disabled || controlEl.readOnly) return null;
          const r = controlEl.getBoundingClientRect();
          // Clicking the text segments of date/time inputs (or their <label>) edits inline;
          // only intercept color inputs or direct clicks on the calendar/clock picker icon.
          const openOverlay = kind === "color" || (!viaLabel && localX >= r.right - 34);
          if (!openOverlay) return null;
          controlEl.focus?.({ preventScroll: true });
          return {
            intercept: true,
            control: {
              controlId: registerControl(controlEl),
              kind,
              rect: { x: offsetX + r.x, y: offsetY + r.y, width: r.width, height: r.height },
              value: String(controlEl.value ?? ""),
              ...(controlEl.min ? { min: String(controlEl.min) } : {}),
              ...(controlEl.max ? { max: String(controlEl.max) } : {}),
              ...(controlEl.step ? { step: String(controlEl.step) } : {}),
            },
          };
        }
        return null;
      }, params),
      CONTROL_DEADLINE_MS,
    ).catch(() => null);
  }
  async applyControl(input) {
    await withTimeout(
      this.record.page.evaluate(({ controlId, kind, selectedIndex, value }) => {
        const store = globalThis[Symbol.for("squire.viewerControls")];
        const el = store?.refs?.get(controlId)?.deref();
        if (!el || !el.isConnected || el.disabled) return false;
        const win = el.ownerDocument?.defaultView ?? window;
        const setAndFire = (proto, nextValue) => {
          const setter = Object.getOwnPropertyDescriptor(proto, "value")?.set;
          if (setter) setter.call(el, nextValue);
          else el.value = nextValue;
          for (const type of ["input", "change"])
            el.dispatchEvent(new Event(type, { bubbles: true, composed: true }));
          return true;
        };
        if (kind === "select" && el.tagName === "SELECT") {
          if (
            typeof selectedIndex !== "number" ||
            selectedIndex < 0 ||
            selectedIndex >= el.options.length
          )
            return false;
          const opt = el.options[selectedIndex];
          const parent = opt.parentElement;
          if (opt.disabled || (parent?.tagName === "OPTGROUP" && parent.disabled)) return false;
          const setter = Object.getOwnPropertyDescriptor(
            win.HTMLSelectElement.prototype,
            "value",
          )?.set;
          if (setter) setter.call(el, opt.value);
          el.selectedIndex = selectedIndex;
          for (const type of ["input", "change"])
            el.dispatchEvent(new Event(type, { bubbles: true, composed: true }));
          return true;
        }
        if (
          el.tagName === "INPUT" &&
          !el.readOnly &&
          String(el.type || "").toLowerCase() === kind &&
          typeof value === "string"
        )
          return setAndFire(win.HTMLInputElement.prototype, value);
        return false;
      }, input),
      CONTROL_DEADLINE_MS,
    );
  }
  async releaseHeld() {
    const cdp = this.cdp;
    this.interceptedControlButton = null;
    for (const button of [...this.buttons]) {
      this.buttons.delete(button);
      await cdp
        ?.send("Input.dispatchMouseEvent", {
          type: "mouseReleased",
          ...this.position,
          button,
          buttons: this.mask(),
          clickCount: 1,
        })
        .catch(() => {});
    }
    for (const [key, spec] of [...this.keys.entries()]) {
      this.keys.delete(key);
      if (cdp) await this.dispatchKey(cdp, spec, true).catch(() => {});
    }
  }
  async close() {
    if (this.closed) return;
    for (const entry of this.queue.splice(0))
      if (!entry.internal)
        this.complete(entry, this.failure("stream_inactive", "Stream is not active."));
    if (this.running) await withTimeout(this.running, 2000).catch(() => {});
    await this.releaseHeld();
    this.closed = true;
    await this.cdp?.detach().catch(() => {});
    this.cdp = null;
  }
}

/** One per viewed tab: owns a single persistent CDP session for screencasting
 * (never torn down between motion and idle). */
class CaptureCoordinator {
  constructor(viewer, record) {
    this.viewer = viewer;
    this.record = record;
    this.tab = record.tab;
    this.page = record.page;
    const saved = viewer.epochs.get(this.tab) ?? { capture: 0, geometry: 0, seq: 0 };
    this.captureEpoch = saved.capture;
    this.geometryEpoch = saved.geometry;
    this.seq = saved.seq;
    this.state = "stopped";
    this.chain = Promise.resolve();
    this.cdp = null;
    this.geometry = null;
    this.output = null;
    this.latest = null;
    this.demand = {
      maxWidth: DEFAULT_MAX_WIDTH,
      maxHeight: DEFAULT_MAX_HEIGHT,
      quality: DEFAULT_QUALITY,
      exact: false,
    };
    this.activeScreencast = null;
    this.lastRestart = 0;
    this.rejections = 0;
    this.failures = [];
    this.demandTimer = null;
    this.snapshotTimer = null;
    this.exactTimer = null;
    this.lastActivity = Date.now();
    this.visibleSize = undefined;
    this.critical = null;
    this.closed = false;
    this.release = record.context.runtime.holdViewer();
  }
  enqueue(step) {
    const task = this.chain.then(() => (this.closed ? undefined : step()));
    this.chain = task.catch(() => {});
    return task;
  }
  transition(step) {
    return this.enqueue(step).catch((error) => this.failed(error));
  }
  saveEpochs() {
    this.viewer.epochs.set(this.tab, {
      capture: this.captureEpoch,
      geometry: this.geometryEpoch,
      seq: this.seq,
    });
  }
  nextEpoch() {
    if (this.captureEpoch >= U32 - 1) throw typed("epoch_exhausted", "Capture identity exhausted.");
    this.captureEpoch += 1;
    this.saveEpochs();
    this.viewer.media.invalidate(this.tab, this.captureEpoch);
    return this.captureEpoch;
  }
  nextSeq() {
    if (this.seq >= U32 - 1) {
      this.seq = 0;
      this.nextEpoch();
    }
    this.seq += 1;
    this.saveEpochs();
    return this.seq;
  }
  start() {
    return this.enqueue(() => this.begin()).catch((error) => {
      if (this.page.isClosed?.()) throw error;
      this.failed(error).catch(() => {});
    });
  }
  async readGeometry(cdp) {
    const metrics = await cdp.send("Page.getLayoutMetrics");
    const visual = metrics.cssVisualViewport ?? metrics.visualViewport ?? {};
    const viewport = this.page.viewportSize() ?? {
      width: Math.round(visual.clientWidth),
      height: Math.round(visual.clientHeight),
    };
    if (!(viewport.width > 0 && viewport.height > 0)) throw typed("geometry_unavailable");
    let dpr = 1;
    try {
      const { result } = await cdp.send("Runtime.evaluate", {
        expression: "window.devicePixelRatio",
        returnByValue: true,
      });
      if (finite(result?.value) && result.value > 0) dpr = Math.min(4, Math.max(0.5, result.value));
    } catch {
      // Default DPR 1.
    }
    return {
      cssWidth: viewport.width,
      cssHeight: viewport.height,
      dpr,
      pageX: visual.pageX ?? 0,
      pageY: visual.pageY ?? 0,
    };
  }
  outputSize(geometry) {
    const srcW = Math.max(2, Math.round(geometry.cssWidth * geometry.dpr));
    const srcH = Math.max(2, Math.round(geometry.cssHeight * geometry.dpr));
    const maxW = Math.max(240, Math.min(3840, this.demand.maxWidth || DEFAULT_MAX_WIDTH));
    const maxH = Math.max(240, Math.min(2160, this.demand.maxHeight || DEFAULT_MAX_HEIGHT));
    const scale = Math.min(1, maxW / srcW, maxH / srcH);
    // Keep even dimensions for H.264 I420 encoding.
    const width = Math.max(2, Math.floor(srcW * scale) & ~1);
    const height = Math.max(2, Math.floor(srcH * scale) & ~1);
    return { width, height, sourceWidth: srcW, sourceHeight: srcH, scale };
  }
  isStale(cdp, epoch) {
    return (
      this.closed ||
      (cdp !== undefined && this.cdp !== cdp) ||
      (epoch !== undefined && this.captureEpoch !== epoch)
    );
  }
  updateGeometry(geometry) {
    const prev = this.geometry;
    const changed =
      !prev ||
      prev.cssWidth !== geometry.cssWidth ||
      prev.cssHeight !== geometry.cssHeight ||
      prev.dpr !== geometry.dpr;
    this.geometry = geometry;
    if (changed) {
      this.geometryEpoch = this.geometryEpoch >= U32 - 1 ? 1 : this.geometryEpoch + 1;
      this.saveEpochs();
    }
    return changed;
  }
  async begin() {
    await this.detach();
    if (this.closed) return;
    if (this.viewer.isSuspended(this.tab)) {
      this.state = "suspended";
      return;
    }
    this.state = "starting";
    const epoch = this.nextEpoch();
    const cdp = await withTimeout(
      this.page.context().newCDPSession(this.page),
      SCREENSHOT_DEADLINE_MS,
      "capture_session_timeout",
    );
    if (this.isStale(undefined, epoch)) {
      await cdp.detach().catch(() => {});
      return;
    }
    this.cdp = cdp;
    try {
      const geometry = await this.readGeometry(cdp);
      this.updateGeometry(geometry);
      if (this.visibleSize !== false) {
        try {
          await cdp.send("Emulation.setVisibleSize", {
            width: geometry.cssWidth,
            height: geometry.cssHeight,
          });
          this.visibleSize = true;
        } catch {
          if (this.visibleSize === undefined) this.visibleSize = false;
        }
      }
      const output = this.outputSize(geometry);
      this.output = output;
      const quality = this.demand.quality || DEFAULT_QUALITY;
      if (this.isStale(undefined, epoch)) return;
      let gotFirstFrame = false;
      cdp.on("Page.screencastFrame", (event) => {
        gotFirstFrame = true;
        this.onFrame(cdp, epoch, event);
      });
      await cdp.send("Page.enable");
      await this.startScreencastOn(cdp, output, quality);
      this.state = "live";
      this.lastRestart = Date.now();
      this.failures = [];
      this.announce();
      // Fallback initial still only if an idle tab emits no screencast frame within 250 ms.
      setTimeout(() => {
        if (gotFirstFrame || this.isStale(cdp, epoch)) return;
        const stillCodec = this.demand.exact ? "png" : "jpeg";
        void this.captureStill(cdp, stillCodec, geometry, output, quality)
          .then((bytes) => {
            if (!gotFirstFrame && bytes && !this.isStale(undefined, epoch))
              this.ingest(bytes, stillCodec, epoch, this.demand.exact);
          })
          .catch(() => {});
      }, 250);
    } catch (error) {
      if (this.cdp === cdp) this.cdp = null;
      await cdp.detach().catch(() => {});
      throw error;
    }
  }
  async startScreencastOn(cdp, output, quality) {
    this.activeScreencast = { width: output.width, height: output.height, quality };
    await cdp.send("Page.startScreencast", {
      format: "jpeg",
      quality,
      maxWidth: output.width,
      maxHeight: output.height,
      everyNthFrame: 1,
    });
  }
  /** Updates screencast dimensions/quality on the SAME persistent CDP session
   * without tearing down or recreating the session. */
  async reconfigureScreencast() {
    if (this.closed || this.state !== "live" || !this.cdp || !this.geometry) return;
    const cdp = this.cdp;
    const output = this.outputSize(this.geometry);
    const quality = this.demand.quality || DEFAULT_QUALITY;
    const active = this.activeScreencast;
    if (
      active &&
      Math.abs(active.width - output.width) <= 32 &&
      Math.abs(active.height - output.height) <= 32 &&
      active.quality === quality
    )
      return;
    this.output = output;
    await cdp.send("Page.stopScreencast").catch(() => {});
    if (this.closed || this.cdp !== cdp) return;
    await this.startScreencastOn(cdp, output, quality);
    this.lastRestart = Date.now();
    this.announce();
  }
  /** On-demand crisp PNG capture when exactDetail is enabled and page is still. */
  async sendExactPng() {
    if (this.closed || !this.demand.exact || !this.cdp || !this.geometry) return;
    const cdp = this.cdp;
    const epoch = this.captureEpoch;
    const output = this.output ?? this.outputSize(this.geometry);
    if (this.activeScreencast) await cdp.send("Page.stopScreencast").catch(() => {});
    if (this.isStale(cdp, epoch)) return;
    const bytes = await this.captureStill(cdp, "png", this.geometry, output, 90).catch(() => null);
    if (bytes && !this.isStale(undefined, epoch)) this.ingest(bytes, "png", epoch, true);
    if (this.isStale(cdp, epoch)) return;
    await this.startScreencastOn(cdp, output, this.demand.quality || DEFAULT_QUALITY).catch(
      () => {},
    );
  }
  async captureStill(cdp, codec, geometry, output, quality) {
    const params = { format: codec, captureBeyondViewport: false, fromSurface: true };
    if (codec === "jpeg") params.quality = quality;
    if (output.scale < 1)
      params.clip = {
        x: geometry.pageX,
        y: geometry.pageY,
        width: geometry.cssWidth,
        height: geometry.cssHeight,
        scale: output.scale,
      };
    const { data } = await withTimeout(
      cdp.send("Page.captureScreenshot", params),
      SCREENSHOT_DEADLINE_MS,
      "screenshot_timeout",
    );
    return Buffer.from(data, "base64");
  }
  validate(bytes, codec) {
    if (!bytes.length || bytes.length > MAX_IMAGE || !this.geometry) return null;
    const size = codec === "png" ? pngDimensions(bytes) : jpegDimensions(bytes);
    if (!size || size.width < 1 || size.height < 1) return null;
    const { cssWidth, cssHeight } = this.geometry;
    const error = Math.abs(size.width * cssHeight - size.height * cssWidth);
    if (error > size.height * cssWidth * ASPECT_TOLERANCE) return null;
    return size;
  }
  ingest(bytes, codec, epoch, still) {
    const size = this.validate(bytes, codec);
    if (!size) {
      if (++this.rejections >= 30) {
        this.rejections = 0;
        this.requestRestart();
      }
      return null;
    }
    this.rejections = 0;
    if (!budget.admits(bytes.length, this.latest)) return null;
    const frame = Object.freeze({
      captureEpoch: epoch,
      geometryEpoch: this.geometryEpoch,
      seq: this.nextSeq(),
      codec,
      cssWidth: this.geometry.cssWidth,
      cssHeight: this.geometry.cssHeight,
      pixelWidth: size.width,
      pixelHeight: size.height,
      still: Boolean(still),
      bytes,
    });
    budget.release(this.latest);
    budget.retain(frame);
    this.latest = frame;
    this.viewer.publish(this.record, frame);
    return frame;
  }
  onFrame(cdp, epoch, event) {
    if (this.cdp !== cdp || this.captureEpoch !== epoch || this.closed) return;
    // Acknowledge immediately so Chromium keeps pumping frames without stalling.
    cdp.send("Page.screencastFrameAck", { sessionId: event.sessionId }).catch(() => {});
    let bytes = null;
    try {
      bytes = Buffer.from(event.data, "base64");
    } catch {
      return;
    }
    const frame = this.ingest(bytes, "jpeg", epoch, false);
    if (frame && this.demand.exact) this.scheduleExactPng();
  }
  scheduleExactPng() {
    clearTimeout(this.exactTimer);
    if (this.closed || !this.demand.exact) return;
    this.exactTimer = setTimeout(() => {
      this.exactTimer = null;
      this.transition(() => this.sendExactPng());
    }, 350);
  }
  noteActivity() {
    this.lastActivity = Date.now();
    if (this.demand.exact) this.scheduleExactPng();
  }
  requestRestart() {
    if (Date.now() - this.lastRestart < RESTART_COOLDOWN_MS) return;
    this.lastRestart = Date.now();
    this.transition(() => (this.state === "live" ? this.begin() : undefined));
  }
  setDemand(demand) {
    const prevExact = this.demand.exact;
    const maxWidth = intIn(demand?.maxWidth, 240, 3840) ? demand.maxWidth : this.demand.maxWidth;
    const maxHeight = intIn(demand?.maxHeight, 240, 2160)
      ? demand.maxHeight
      : this.demand.maxHeight;
    const quality = intIn(demand?.quality, 50, 95) ? demand.quality : DEFAULT_QUALITY;
    const exact = demand?.exact === true;
    this.demand = { maxWidth, maxHeight, quality, exact };
    if (!exact) {
      clearTimeout(this.exactTimer);
      this.exactTimer = null;
    } else if (!prevExact) {
      this.transition(() => this.sendExactPng());
    }
    clearTimeout(this.demandTimer);
    const wait = Math.max(0, this.lastRestart + 250 - Date.now());
    this.demandTimer = setTimeout(() => {
      this.demandTimer = null;
      this.transition(() => this.reconfigureScreencast());
    }, wait);
  }
  suspend() {
    this.critical = withTimeout(
      this.enqueue(async () => {
        await this.detach();
        if (this.state !== "failed") this.state = "suspended";
      }),
      3 * STOP_DEADLINE_MS,
    ).catch(() => {});
    return this.critical;
  }
  resume() {
    const task = this.transition(() => {
      if (this.closed || !this.viewer.isViewing(this.tab) || this.viewer.isSuspended(this.tab))
        return;
      if (this.state === "snapshots") {
        this.scheduleSnapshot(0);
        return;
      }
      if (this.state === "failed") return;
      return this.begin();
    });
    const guard = task.finally(() => {
      if (this.critical === guard) this.critical = null;
    });
    this.critical = guard;
    return task;
  }
  async failed(error) {
    if (this.closed) return;
    if (this.page.isClosed?.()) {
      this.fail(error);
      return;
    }
    const now = Date.now();
    this.failures = this.failures.filter((at) => now - at < 30_000);
    this.failures.push(now);
    if (this.failures.length >= 3) {
      await this.enqueue(() => this.enterSnapshots());
      return;
    }
    await sleep(250);
    await this.enqueue(() => this.begin()).catch((next) => this.failed(next));
  }
  async enterSnapshots() {
    await this.detach();
    this.nextEpoch();
    this.state = "snapshots";
    this.snapshotFailures = 0;
    this.snapshotRetryAt = Date.now() + 30_000;
    this.retriedEventDriven = false;
    this.announce();
    this.scheduleSnapshot(0);
  }
  scheduleSnapshot(delay) {
    clearTimeout(this.snapshotTimer);
    if (this.closed) return;
    this.snapshotTimer = setTimeout(() => {
      this.snapshotTimer = null;
      this.enqueue(() => this.pollSnapshot()).catch(() => {});
    }, delay);
  }
  async pollSnapshot() {
    if (this.closed || this.state !== "snapshots" || this.viewer.isSuspended(this.tab)) return;
    if (!this.retriedEventDriven && Date.now() >= this.snapshotRetryAt) {
      this.retriedEventDriven = true;
      try {
        await this.begin();
        return;
      } catch {
        await this.detach();
        this.state = "snapshots";
      }
    }
    const idle = Date.now() - this.lastActivity;
    const codec = this.demand.exact && idle >= 400 ? "png" : "jpeg";
    try {
      const viewport = this.page.viewportSize();
      if (
        viewport &&
        this.updateGeometry({
          cssWidth: viewport.width,
          cssHeight: viewport.height,
          dpr: this.geometry?.dpr ?? 1,
          pageX: 0,
          pageY: 0,
        })
      )
        this.announce();
      const bytes = await withTimeout(
        this.page.screenshot({
          type: codec,
          ...(codec === "jpeg" ? { quality: this.demand.quality || DEFAULT_QUALITY } : {}),
          timeout: SCREENSHOT_DEADLINE_MS,
        }),
        SCREENSHOT_DEADLINE_MS + 500,
      );
      this.ingest(bytes, codec, this.captureEpoch, codec === "png");
      this.snapshotFailures = 0;
    } catch (error) {
      if (++this.snapshotFailures >= 3) {
        this.fail(error);
        return;
      }
    }
    this.scheduleSnapshot(idle < 2000 ? 250 : 1000);
  }
  fail(error) {
    this.state = "failed";
    const lost =
      this.page.isClosed?.() ||
      /target (page, context or browser )?(has been )?closed|browser has (been closed|disconnected)|session closed/i.test(
        String(error?.message ?? ""),
      );
    this.viewer.emit({
      event: "viewer_capture_error",
      tab: this.tab,
      code: lost ? "browser_lost" : "capture_failed",
      message: lost ? "The browser process ended." : "The browser tab could not be captured.",
    });
    this.announce();
  }
  announce() {
    this.viewer.emit({ event: "viewer_epoch", tab: this.tab, ...this.snapshot() });
  }
  snapshot() {
    const output = this.output;
    return {
      captureEpoch: this.captureEpoch,
      geometryEpoch: this.geometryEpoch,
      state: this.state,
      cssWidth: this.geometry?.cssWidth ?? 0,
      cssHeight: this.geometry?.cssHeight ?? 0,
      dpr: this.geometry?.dpr ?? 1,
      pixelWidth: output?.width ?? 0,
      pixelHeight: output?.height ?? 0,
      reducedDetail: Boolean(output && output.scale < 1),
    };
  }
  async detach() {
    clearTimeout(this.snapshotTimer);
    this.snapshotTimer = null;
    clearTimeout(this.exactTimer);
    this.exactTimer = null;
    this.activeScreencast = null;
    const cdp = this.cdp;
    this.cdp = null;
    if (!cdp) return;
    await withTimeout(cdp.send("Page.stopScreencast"), STOP_DEADLINE_MS).catch(() => {});
    await withTimeout(cdp.detach(), STOP_DEADLINE_MS).catch(() => {});
  }
  async close() {
    if (this.closed) return;
    this.closed = true;
    clearTimeout(this.demandTimer);
    clearTimeout(this.exactTimer);
    await withTimeout(this.chain, 3 * STOP_DEADLINE_MS).catch(() => {});
    await this.detach();
    budget.release(this.latest);
    this.latest = null;
    this.viewer.media.cancel(this.tab);
    this.release();
  }
}

let sharedMedia = null;
function defaultMedia() {
  if (!sharedMedia) {
    sharedMedia = new MediaChannel({
      onClose: (error) => {
        process.stderr.write(
          `${new Date().toISOString()} browser media channel closed: ${error?.message}\n`,
        );
      },
    });
    sharedMedia.connect();
  }
  return sharedMedia;
}

class BrowserViewer {
  constructor(tabs, emit, media = defaultMedia()) {
    this.tabs = tabs;
    this.emit = emit;
    this.media = media;
    this.viewers = new Map();
    this.captures = new Map();
    this.starting = new Map();
    this.inputs = new Map();
    this.epochs = new Map();
    this.suspensions = new Map();
    this.favicons = new Map();
  }
  favicon(page) {
    const url = page.url();
    if (!/^https?:/i.test(url)) return Promise.resolve(null);
    const known = this.favicons.get(url);
    if (known !== undefined) return Promise.resolve(known);
    const read = (async () => {
      const links = page.locator(FAVICON_LINKS);
      const declared = (await links.count()) > 0 ? await links.first().getAttribute("href") : null;
      const target = new URL(declared || "/favicon.ico", url);
      if (target.protocol === "data:")
        return target.href.length <= MAX_FAVICON_BYTES * 2 ? target.href : null;
      if (target.protocol !== "https:" && target.protocol !== "http:") return null;
      const response = await page
        .context()
        .request.get(target.href, { timeout: FAVICON_TIMEOUT_MS, maxRedirects: 3 });
      if (!response.ok()) return null;
      const type = (response.headers()["content-type"] ?? "").split(";")[0].trim().toLowerCase();
      if (!type.startsWith("image/")) return null;
      const body = await response.body();
      if (!body.length || body.length > MAX_FAVICON_BYTES) return null;
      return `data:${type};base64,${body.toString("base64")}`;
    })().catch(() => null);
    this.favicons.set(url, read);
    void read.then((icon) => {
      if (this.favicons.get(url) !== read) return;
      this.favicons.set(url, icon);
      while (this.favicons.size > MAX_FAVICONS)
        this.favicons.delete(this.favicons.keys().next().value);
    });
    return read;
  }
  knownFavicon(record) {
    const known = this.favicons.get(record.page.url());
    if (known === undefined) {
      void this.favicon(record.page).then((icon) => {
        if (icon !== null) this.tabs.refreshMetadata(record);
      });
      return null;
    }
    return typeof known === "string" ? known : null;
  }
  authorize(scope, tab) {
    const record = this.tabs.resolve(tab);
    if (!scope || !record.scopes.has(scope))
      throw new Error("Tab is not attached to this conversation.");
    return record;
  }
  async request(request) {
    const { action, scope, tab, viewer: id, input } = request;
    if (action === "stop") {
      await this.stop(id);
      return {};
    }
    if (action === "list") {
      // `all` lists every tab some conversation or thread owns, with its owners,
      // for the one shared browser; Rust resolves and validates each owner.
      const all = request.all === true;
      return {
        tabs: await Promise.all(
          this.tabs
            .list()
            .filter((r) => (all ? r.scopes.size > 0 : r.scopes.has(scope)))
            .map(async (r) => ({
              ...(all ? { scopes: [...r.scopes] } : {}),
              working: r.working === true,
              tab: r.tab,
              title: await r.page.title().catch(() => ""),
              url: r.page.url(),
              favicon: this.knownFavicon(r),
              viewport: r.page.viewportSize(),
              defaultViewport: r.context.runtime.viewport(),
              private: r.private,
              opener: r.opener,
              headless: r.context.headless,
            })),
        ),
      };
    }
    const record = this.authorize(scope, tab);
    if (action === "close") {
      await this.tabs.run(tab, (current) => current.page.close());
      return {};
    }
    if (action === "demand") {
      this.captures.get(tab)?.setDemand?.(request.demand);
      return {};
    }
    if (action === "start") {
      if (this.viewers.has(id)) throw new Error("Viewer already exists.");
      if (this.viewers.size >= MAX_VIEWERS) {
        const error = new Error("Too many browser viewers.");
        error.code = "too_many_browser_viewers";
        throw error;
      }
      this.viewers.set(id, { scope, tab });
      try {
        await this.capture(record);
        return {
          ...(this.captures.get(tab)?.snapshot?.() ?? {}),
          inputOwner: this.inputs.get(tab)?.owner ?? null,
        };
      } catch (error) {
        await this.stop(id);
        throw error;
      }
    }
    const v = this.viewers.get(id);
    if (!v || v.scope !== scope || v.tab !== tab) throw new Error("Viewer is no longer active.");
    record.lastActivity = Date.now();
    record.context.runtime.touch();
    const tabInput = this.inputs.get(tab);
    if (!tabInput) throw new Error("Stream is not active.");
    if (action === "claim_input") {
      tabInput.claim(id, true);
      return { inputOwner: id };
    }
    if (action === "release_input") {
      tabInput.leave(id);
      return { inputOwner: tabInput.owner };
    }
    if (action !== "input" || !input) throw new Error("Invalid viewer input.");
    return tabInput.admit({
      viewer: id,
      correlation: request.correlation,
      inputSeq: request.inputSeq,
      geometryEpoch: request.geometryEpoch,
      input,
    });
  }
  async capture(record) {
    const tab = record.tab;
    if (this.starting.has(tab)) return this.starting.get(tab);
    if (this.captures.has(tab)) return;
    if (this.captures.size + this.starting.size >= MAX_CAPTURES)
      throw new Error("Too many active browser tabs.");
    const task = this.startCapture(record);
    this.starting.set(tab, task);
    try {
      await task;
      if (!this.inputs.has(tab)) this.inputs.set(tab, new TabInput(this, record));
    } finally {
      this.starting.delete(tab);
    }
  }
  async startCapture(record) {
    const coordinator = new CaptureCoordinator(this, record);
    this.captures.set(record.tab, coordinator);
    try {
      await coordinator.start();
    } catch (error) {
      this.captures.delete(record.tab);
      await coordinator.close();
      throw error;
    }
  }
  isSuspended(tab) {
    return (this.suspensions.get(tab) ?? 0) > 0;
  }
  async withCaptureSuspended(tab, operation) {
    const held = SUSPENDED.getStore();
    if (held?.has(tab)) return operation();
    this.suspensions.set(tab, (this.suspensions.get(tab) ?? 0) + 1);
    const capture = this.captures.get(tab);
    try {
      await capture?.suspend?.();
      return await SUSPENDED.run(new Set([...(held ?? []), tab]), operation);
    } finally {
      capture?.noteActivity?.();
      const left = (this.suspensions.get(tab) ?? 1) - 1;
      if (left > 0) this.suspensions.set(tab, left);
      else {
        this.suspensions.delete(tab);
        if (this.tabs.live?.has(tab) !== false) this.captures.get(tab)?.resume?.();
      }
    }
  }
  async agentEnter(tab) {
    this.captures.get(tab)?.noteActivity?.();
    await this.inputs.get(tab)?.interrupt();
  }
  agentLeave(tab) {
    this.captures.get(tab)?.noteActivity?.();
  }
  resize(record, { width, height }) {
    return this.tabs
      .run(record.tab, () =>
        this.withCaptureSuspended(record.tab, () => record.page.setViewportSize({ width, height })),
      )
      .then(() => {
        this.tabs.refreshMetadata(record);
        return { viewport: record.page.viewportSize() };
      });
  }
  publish(record, frame) {
    if (!this.tabs.live.has(record.tab) || !this.isViewing(record.tab)) return false;
    return this.media.publish(record.tab, frame);
  }
  isViewing(tab) {
    return [...this.viewers.values()].some((viewer) => viewer.tab === tab);
  }
  async stop(id) {
    const v = this.viewers.get(id);
    if (!v) return;
    this.viewers.delete(id);
    const record = this.tabs.live.get(v.tab);
    if (record) record.lastActivity = Date.now();
    this.inputs.get(v.tab)?.leave(id);
    await this.starting.get(v.tab)?.catch(() => {});
    if (this.isViewing(v.tab)) return;
    const input = this.inputs.get(v.tab);
    this.inputs.delete(v.tab);
    await input?.close();
    const capture = this.captures.get(v.tab);
    if (capture) {
      this.captures.delete(v.tab);
      await capture.close();
    }
    this.media.cancel(v.tab);
  }
  closed(tab) {
    this.epochs.delete(tab);
    for (const [id, v] of this.viewers)
      if (v.tab === tab) {
        this.stop(id).catch(() => {});
      }
  }
  async shutdown() {
    await Promise.all([...this.viewers.keys()].map((id) => this.stop(id)));
  }
}
module.exports = { BrowserViewer, CaptureCoordinator, TabInput };
