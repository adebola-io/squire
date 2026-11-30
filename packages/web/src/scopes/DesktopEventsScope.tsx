import { createScope, onSetup, useScopeContext, type Cell } from "retend";
import { useDocumentVisibility } from "retend-utils/hooks";
import type { JSX } from "retend/jsx-runtime";

import {
  DesktopEvent,
  parseDesktopMessage,
  type ConnectionOpenedEvent,
  type DesktopMessage,
  type DesktopMessageOf,
} from "@/platform/desktopEvents";
import { devicePath, LOCAL_DEVICE, type DeviceId } from "@/platform/deviceScope";
import { getWebSocketUrl } from "@/platform/host";

/** How long a paired computer's socket outlives its last listener, so a view that redraws does
 * not close and reopen the tunnel behind it.
 */
const REMOTE_CLOSE_DELAY_MS = 30_000;
/** Initial reconnect delay after a socket drops. */
const RECONNECT_DELAY_MS = 1000;
/** Local socket retries back off up to this ceiling while the server is down. */
const LOCAL_RECONNECT_MAX_MS = 15_000;
/** A paired computer that is off can take a while to come back, and every attempt goes through
 * this computer's relay, so its retries back off up to this.
 */
const REMOTE_RECONNECT_MAX_MS = 30_000;

/** One reconnecting desktop events socket and its EventTarget. */
interface SocketChannel {
  target: EventTarget;
  socket: WebSocket | null;
  subscribers: number;
  closeTimer: ReturnType<typeof setTimeout> | null;
  reconnectTimer: ReturnType<typeof setTimeout> | null;
  retryDelay: number;
  wanted: boolean;
}

type DesktopEventsState = Pick<ReturnType<typeof createSocketHub>, "target" | "remote">;
const DesktopEventsScope = createScope<DesktopEventsState>("DesktopEvents");

const eventsUrl = (device: DeviceId) => getWebSocketUrl(devicePath(device, "/desktop/events"));

/** One validated message on `target`. A malformed one is logged and dropped. */
function deliver(target: EventTarget, data: string) {
  let message: DesktopMessage;
  try {
    message = parseDesktopMessage(JSON.parse(data));
  } catch (error) {
    console.error("Dropping malformed desktop event:", error, data);
    return;
  }
  target.dispatchEvent(new DesktopEvent(message));
}

function desktopListener<Type extends DesktopMessage["type"]>(
  handler: (message: DesktopMessageOf<Type>) => void,
): EventListener {
  return (event: Event) => {
    // Sound by construction: this listener was registered under exactly `type`,
    // and only DesktopEvents are dispatched on this target.
    if (event instanceof DesktopEvent) handler(event.message as DesktopMessageOf<Type>);
  };
}

/** Sockets for this computer and for each paired one. This computer's is opened by `start` and
 * kept open; a paired one opens for its first subscriber and closes soon after its last, since
 * every socket it holds keeps that computer's tunnel awake.
 */
function createSocketHub(isVisible: () => boolean) {
  const newChannel = (): SocketChannel => ({
    target: new EventTarget(),
    socket: null,
    subscribers: 0,
    closeTimer: null,
    reconnectTimer: null,
    retryDelay: RECONNECT_DELAY_MS,
    wanted: true,
  });
  const local = newChannel();
  const remotes = new Map<DeviceId, SocketChannel>();
  let closed = false;
  let localNeedsResync = false;

  const sendVisibility = () => {
    if (local.socket?.readyState !== WebSocket.OPEN) return;
    local.socket.send(JSON.stringify({ type: "visibility", visible: isVisible() }));
  };

  const connect = (device: DeviceId, channel: SocketChannel, isLocal: boolean) => {
    channel.reconnectTimer = null;
    const events = new WebSocket(eventsUrl(device));
    channel.socket = events;
    events.addEventListener("open", () => {
      channel.retryDelay = RECONNECT_DELAY_MS;
      if (isLocal) {
        sendVisibility();
        if (localNeedsResync) {
          const opened: ConnectionOpenedEvent = { type: "connection.opened" };
          channel.target.dispatchEvent(new DesktopEvent(opened));
        }
        localNeedsResync = true;
      } else {
        const opened: ConnectionOpenedEvent = { type: "connection.opened" };
        channel.target.dispatchEvent(new DesktopEvent(opened));
      }
    });
    events.addEventListener("message", (event) => deliver(channel.target, event.data));
    events.addEventListener("close", () => {
      if (isLocal) localNeedsResync = true;
      if (closed || !channel.wanted) return;
      channel.reconnectTimer = setTimeout(
        () => connect(device, channel, isLocal),
        channel.retryDelay,
      );
      channel.retryDelay = Math.min(
        channel.retryDelay * 2,
        isLocal ? LOCAL_RECONNECT_MAX_MS : REMOTE_RECONNECT_MAX_MS,
      );
    });
    events.addEventListener("error", () => events.close());
  };

  const disposeChannel = (channel: SocketChannel) => {
    channel.wanted = false;
    if (channel.closeTimer !== null) clearTimeout(channel.closeTimer);
    if (channel.reconnectTimer !== null) clearTimeout(channel.reconnectTimer);
    channel.closeTimer = null;
    channel.reconnectTimer = null;
    channel.socket?.close();
  };

  const open = (device: DeviceId) => {
    let channel = remotes.get(device);
    if (channel === undefined) {
      channel = newChannel();
      remotes.set(device, channel);
      connect(device, channel, false);
    }
    if (channel.closeTimer !== null) {
      clearTimeout(channel.closeTimer);
      channel.closeTimer = null;
    }
    channel.subscribers += 1;
    return channel.target;
  };

  const release = (device: DeviceId) => {
    const channel = remotes.get(device);
    if (channel === undefined) return;
    channel.subscribers = Math.max(0, channel.subscribers - 1);
    if (channel.subscribers > 0 || channel.closeTimer !== null) return;
    channel.closeTimer = setTimeout(() => {
      disposeChannel(channel);
      if (remotes.get(device) === channel) remotes.delete(device);
    }, REMOTE_CLOSE_DELAY_MS);
  };

  return {
    target: local.target,
    remote: { open, release },
    start: () => connect(LOCAL_DEVICE, local, true),
    sendVisibility,
    stop: () => {
      closed = true;
      disposeChannel(local);
      for (const channel of remotes.values()) disposeChannel(channel);
      remotes.clear();
    },
  };
}

interface DesktopEventsProviderProps {
  children: JSX.Children;
}

interface DeviceSubscription {
  device: DeviceId;
  target: EventTarget;
  listener: EventListener;
}

/** Owns every events socket. Each computer has its own target, so a handler hears only the
 * computers it asked for: this computer's through `onDesktopEvent`, a paired one's through
 * `onDeviceEvent`.
 */
export function DesktopEventsProvider(props: DesktopEventsProviderProps) {
  const { children } = props;
  const visible = useDocumentVisibility();
  const hub = createSocketHub(() => visible.get() === "visible");

  onSetup(() => {
    hub.start();
    return () => hub.stop();
  });
  // The server counts windows that can see it, so it knows when a tunnel is worth keeping awake.
  // Told on open, then on every change.
  visible.listen(() => hub.sendVisibility());

  const eventsValue = { target: hub.target, remote: hub.remote };
  return <DesktopEventsScope.Provider value={eventsValue}>{children}</DesktopEventsScope.Provider>;
}

/** This computer's events only. A paired computer's come from `onDeviceEvent`. */
export function onDesktopEvent<Type extends DesktopMessage["type"]>(
  type: Type,
  handler: (message: DesktopMessageOf<Type>) => void,
) {
  const { target } = useScopeContext(DesktopEventsScope);
  onSetup(() => {
    const listener = desktopListener(handler);
    target.addEventListener(type, listener);
    return () => target.removeEventListener(type, listener);
  });
}

/** `type` from whichever computer `device` names, this one included. */
export function onEventFrom<Type extends DesktopMessage["type"]>(
  device: Cell<DeviceId | null>,
  type: Type,
  handler: (message: DesktopMessageOf<Type>) => void,
) {
  onDesktopEvent(type, (message) => {
    if (device.peek() === LOCAL_DEVICE) handler(message);
  });
  onDeviceEvent(device, type, handler);
}

/** One computer's events, following `device` as it changes. A null device, or this computer,
 * subscribes to nothing: those events arrive through `onDesktopEvent`.
 */
export function onDeviceEvent<Type extends DesktopMessage["type"]>(
  device: Cell<DeviceId | null>,
  type: Type,
  handler: (message: DesktopMessageOf<Type>) => void,
) {
  const { remote } = useScopeContext(DesktopEventsScope);
  let attached: DeviceSubscription | null = null;

  const detach = () => {
    const current = attached;
    if (current === null) return;
    attached = null;
    current.target.removeEventListener(type, current.listener);
    remote.release(current.device);
  };

  const attach = () => {
    const held = device.get();
    const next = held === null || held === LOCAL_DEVICE ? null : held;
    if ((attached?.device ?? null) === next) return;
    detach();
    if (next === null) return;
    const target = remote.open(next);
    const listener = desktopListener(handler);
    target.addEventListener(type, listener);
    attached = { device: next, target, listener };
  };

  // The listener follows the cell and is cleaned up with the component; the socket is released
  // when this component goes away.
  device.listen(attach);
  onSetup(() => {
    attach();
    return detach;
  });
}

/**
 * Events from a set of paired computers, following `devices` as panes open and close.
 * Local devices are ignored here because local events arrive on `onDesktopEvent`.
 */
export function onDevicesEvent<Type extends DesktopMessage["type"]>(
  devices: Cell<DeviceId[]>,
  type: Type,
  handler: (device: DeviceId, message: DesktopMessageOf<Type>) => void,
) {
  const { remote } = useScopeContext(DesktopEventsScope);
  const attached = new Map<DeviceId, DeviceSubscription>();

  const detach = (device: DeviceId) => {
    const current = attached.get(device);
    if (current === undefined) return;
    attached.delete(device);
    current.target.removeEventListener(type, current.listener);
    remote.release(current.device);
  };

  const detachAll = () => {
    for (const device of attached.keys()) detach(device);
  };

  const sync = () => {
    const wanted = new Set(devices.get().filter((device) => device !== LOCAL_DEVICE));
    for (const device of attached.keys()) {
      if (!wanted.has(device)) detach(device);
    }
    for (const device of wanted) {
      if (attached.has(device)) continue;
      const target = remote.open(device);
      const listener = desktopListener<Type>((message) => handler(device, message));
      target.addEventListener(type, listener);
      attached.set(device, { device, target, listener });
    }
  };

  devices.listen(sync);
  onSetup(() => {
    sync();
    return detachAll;
  });
}
