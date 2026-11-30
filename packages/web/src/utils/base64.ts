interface Uint8ArrayWithBase64 extends Uint8Array {
  toBase64?: () => string;
}

/** Encode raw bytes as standard base64, preferring native `Uint8Array.prototype.toBase64()`. */
export function bytesToBase64(bytes: Uint8Array): string {
  const native = (bytes as Uint8ArrayWithBase64).toBase64;
  if (typeof native === "function") return native.call(bytes);
  const chunks: string[] = [];
  const step = 0x8000;
  for (let offset = 0; offset < bytes.length; offset += step) {
    chunks.push(String.fromCharCode(...bytes.subarray(offset, offset + step)));
  }
  return btoa(chunks.join(""));
}

/** Encode raw bytes as a `data:<mime>;base64,...` URI. */
export function bytesToDataUrl(bytes: Uint8Array, mime: string): string {
  return `data:${mime};base64,${bytesToBase64(bytes)}`;
}
