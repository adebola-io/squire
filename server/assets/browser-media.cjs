"use strict";

// Binary media IPC from the Node browser supervisor to Rust.
//
// Rust binds 127.0.0.1:0 before launching the supervisor and passes the
// address, a 256-bit token and the supervisor identity only through this
// process's environment. `captureCredentials` runs as the first synchronous
// supervisor step and removes them from `process.env`, so Chromium and other
// descendants never inherit them.
//
// Wire layout (v3):
//   Handshake: u32 BE length + JSON `{ v: 3, token, supervisor }` (<= 512 B).
//   Frame record:
//     [0..4]   u32 BE body length (everything after these 4 bytes)
//     [4]      u8 version (3)
//     [5]      u8 codec (0 = jpeg, 1 = png)
//     [6]      u8 flags (bit 0 = exact/still)
//     [7]      u8 tab_id length (1..=64)
//     [8..12]  u32 BE captureEpoch
//     [12..16] u32 BE geometryEpoch
//     [16..20] u32 BE seq
//     [20..22] u16 BE cssWidth
//     [22..24] u16 BE cssHeight
//     [24..26] u16 BE pixelWidth
//     [26..28] u16 BE pixelHeight
//     [28..32] u32 BE payloadLength
//     [32..32+tabLen] UTF-8 tab id
//     [32+tabLen..]   raw JPEG/PNG bytes
const net = require("node:net");

const VERSION = 3;
const HEADER_BYTES = 28; // fixed fields inside body (after the 4-byte body length)
const MAX_HANDSHAKE = 512;
const MAX_IMAGE = 32 * 1024 * 1024;
const LOW_RAM = process.env.SQUIRE_LOW_RAM === "1";
const NODE_ENCODED_CAP = (LOW_RAM ? 24 : 48) * 1024 * 1024;
const HIGH_WATER = 256 * 1024;

const ENV_KEYS = {
  address: "SQUIRE_BROWSER_MEDIA_ADDR",
  token: "SQUIRE_BROWSER_MEDIA_TOKEN",
  supervisor: "SQUIRE_BROWSER_MEDIA_SUPERVISOR",
};

let credentials = null;

/** Copies the IPC credentials into private module state and deletes them from
 * the environment. Safe to call more than once; only the first call reads. */
function captureCredentials(env = process.env) {
  const address = env[ENV_KEYS.address];
  const token = env[ENV_KEYS.token];
  const supervisor = env[ENV_KEYS.supervisor];
  for (const key of Object.values(ENV_KEYS)) delete env[key];
  if (credentials) return;
  if (
    typeof address === "string" &&
    /^127\.0\.0\.1:\d{1,5}$/.test(address) &&
    typeof token === "string" &&
    /^[0-9a-f]{64}$/.test(token) &&
    typeof supervisor === "string" &&
    /^[0-9a-f]{32}$/.test(supervisor)
  ) {
    const [host, port] = address.split(":");
    credentials = Object.freeze({ host, port: Number(port), token, supervisor });
  }
}

/** Shared accounting for retained encoded source images. */
class EncodedBudget {
  constructor(cap = NODE_ENCODED_CAP) {
    this.cap = cap;
    this.used = 0;
    this.holders = new Map();
  }
  admits(bytes, releasing) {
    const freed = releasing && this.holders.get(releasing) === 1 ? releasing.bytes.length : 0;
    return this.used - freed + bytes <= this.cap;
  }
  retain(frame) {
    const count = this.holders.get(frame) ?? 0;
    if (count === 0) this.used += frame.bytes.length;
    this.holders.set(frame, count + 1);
  }
  release(frame) {
    if (!frame) return;
    const count = this.holders.get(frame);
    if (!count) return;
    if (count === 1) {
      this.holders.delete(frame);
      this.used -= frame.bytes.length;
    } else this.holders.set(frame, count - 1);
  }
}

const budget = new EncodedBudget();

function encodeFrame(tab, frame) {
  const tabBytes = Buffer.from(tab, "utf8");
  if (tabBytes.length === 0 || tabBytes.length > 64) throw new Error("invalid tab id");
  const codecByte = frame.codec === "png" ? 1 : 0;
  const flags = frame.still ? 1 : 0;
  const payload = frame.bytes;
  const bodyLen = HEADER_BYTES + tabBytes.length + payload.length;
  const head = Buffer.allocUnsafe(4 + HEADER_BYTES + tabBytes.length);
  head.writeUInt32BE(bodyLen, 0);
  head[4] = VERSION;
  head[5] = codecByte;
  head[6] = flags;
  head[7] = tabBytes.length;
  head.writeUInt32BE(frame.captureEpoch >>> 0, 8);
  head.writeUInt32BE(frame.geometryEpoch >>> 0, 12);
  head.writeUInt32BE(frame.seq >>> 0, 16);
  head.writeUInt16BE(frame.cssWidth & 0xffff, 20);
  head.writeUInt16BE(frame.cssHeight & 0xffff, 22);
  head.writeUInt16BE(frame.pixelWidth & 0xffff, 24);
  head.writeUInt16BE(frame.pixelHeight & 0xffff, 26);
  head.writeUInt32BE(payload.length >>> 0, 28);
  tabBytes.copy(head, 32);
  return [head, payload];
}

/** One authenticated loopback connection; one replaceable latest pending frame
 * per tab, written round-robin with backpressure awareness. */
class MediaChannel {
  constructor({ onClose = () => {} } = {}) {
    this.onClose = onClose;
    this.socket = null;
    this.ready = false;
    this.closed = false;
    this.pending = new Map();
    this.cursor = 0;
    this.pumping = false;
    this.drainArmed = false;
  }
  get enabled() {
    return credentials !== null && !this.closed;
  }
  connect() {
    if (!credentials || this.socket || this.closed) return;
    const socket = net.connect({ host: credentials.host, port: credentials.port });
    socket.setNoDelay(true);
    this.socket = socket;
    socket.on("connect", () => {
      const hello = Buffer.from(
        JSON.stringify({
          v: VERSION,
          token: credentials.token,
          supervisor: credentials.supervisor,
        }),
        "utf8",
      );
      if (hello.length > MAX_HANDSHAKE) {
        this.fail(new Error("media handshake too large"));
        return;
      }
      const prefix = Buffer.allocUnsafe(4);
      prefix.writeUInt32BE(hello.length, 0);
      socket.write(Buffer.concat([prefix, hello]));
      this.ready = true;
      this.pump();
    });
    // Rust never writes back; any data is a protocol violation.
    socket.on("data", () => this.fail(new Error("unexpected media data")));
    socket.on("error", (error) => this.fail(error));
    socket.on("close", () => this.fail(new Error("media channel closed")));
  }
  fail(error) {
    if (this.closed) return;
    this.closed = true;
    this.ready = false;
    for (const frame of this.pending.values()) budget.release(frame);
    this.pending.clear();
    this.socket?.destroy();
    this.onClose(error);
  }
  /** Replaces this tab's pending latest frame (latest-wins). */
  publish(tab, frame) {
    if (!this.enabled) return false;
    if (frame.bytes.length > MAX_IMAGE || frame.bytes.length === 0) return false;
    const previous = this.pending.get(tab);
    budget.release(previous);
    budget.retain(frame);
    this.pending.set(tab, frame);
    this.pump();
    return true;
  }
  invalidate(tab, captureEpoch) {
    if (this.pending.get(tab)?.captureEpoch < captureEpoch) this.cancel(tab);
  }
  cancel(tab) {
    const pending = this.pending.get(tab);
    if (!pending) return;
    budget.release(pending);
    this.pending.delete(tab);
  }
  pump() {
    if (this.pumping || !this.ready || this.closed) return;
    this.pumping = true;
    try {
      while (this.pending.size && this.socket.writableLength <= HIGH_WATER) {
        const tabs = [...this.pending.keys()];
        const index = this.cursor % tabs.length;
        const tab = tabs[index];
        this.cursor = index + 1;
        const frame = this.pending.get(tab);
        if (!frame) continue;
        this.pending.delete(tab);
        const [head, payload] = encodeFrame(tab, frame);
        this.socket.cork();
        this.socket.write(head);
        this.socket.write(payload);
        this.socket.uncork();
        budget.release(frame);
      }
    } catch (error) {
      this.pumping = false;
      this.fail(error);
      return;
    }
    this.pumping = false;
    if (this.pending.size && !this.drainArmed && !this.closed) {
      this.drainArmed = true;
      this.socket.once("drain", () => {
        this.drainArmed = false;
        this.pump();
      });
    }
  }
}

module.exports = {
  captureCredentials,
  EncodedBudget,
  MediaChannel,
  budget,
  encodeFrame,
  VERSION,
  MAX_IMAGE,
  NODE_ENCODED_CAP,
};
