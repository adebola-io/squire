/** The computer serving the app, reached directly rather than through the relay. */
export const LOCAL_DEVICE = "local";

/** This computer, or a paired one by its account device ID. */
export type DeviceId = string;

const PAIRED_DEVICE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/** This computer, or a paired one by its ID. */
export const isDeviceId = (id: unknown): id is DeviceId =>
  typeof id === "string" && (id === LOCAL_DEVICE || PAIRED_DEVICE.test(id));

/** One conversation, and the computer it lives and runs on. */
export interface ConversationRef {
  device: DeviceId;
  id: string;
}

/** A conversation's key: the bare id on this computer, `device/id` on a paired one, so local
 * drafts, links and caches keep the keys they had before computers were named.
 */
export function refKey(ref: ConversationRef): string {
  return ref.device === LOCAL_DEVICE ? ref.id : `${ref.device}/${ref.id}`;
}

/** One desktop path on `device`. The tunnel forwards the path as it stands, so
 * `/desktop/settings` arrives as `/desktop/settings`; attachments are served by the same tunnel
 * outside `/desktop`.
 */
export function devicePath(device: DeviceId, path: string): string {
  if (device === LOCAL_DEVICE) return path;
  if (!path.startsWith("/desktop/") && !path.startsWith("/attachments/")) return path;
  return `/desktop/remote/proxy/${device}${path}`;
}
