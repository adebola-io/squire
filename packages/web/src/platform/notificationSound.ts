import { Cell, getActiveRenderer, onSetup } from "retend";
import { useDocumentVisibility, useWindowEventListener } from "retend-utils/hooks";

import chimeUrl from "@/assets/notification-chime.wav";
import { readStorageItem, writeStorageItem } from "@/platform/host";

/** Shared lock held by every focused Squire tab; auto-released on blur, hide, close, or crash. */
const APP_FOCUS_LOCK = "squire.app-focused";

/** Exclusive lock serializing completion chime checks across background tabs. */
const NOTIFY_LOCK = "squire.chat-sound-notify";

/** Bounded list of recently chimed completions shared across tabs via localStorage. */
const RECENT_NOTIFICATIONS_KEY = "squire.chatCompletionSound.recent";
const MAX_RECENT_KEYS = 20;

/** Minimum gap between chimes when several chats complete simultaneously. */
const MIN_CHIME_INTERVAL_MS = 500;

export interface NotificationChime {
  /** Play the completion chime when no window of the app is focused, deduplicated by `key`. */
  notify: (key: string) => Promise<void>;
}

function hostWindow(): Window & typeof globalThis {
  return getActiveRenderer().host;
}

function readRecentKeys(): string[] {
  const raw = readStorageItem("local", RECENT_NOTIFICATIONS_KEY);
  if (raw === null) return [];
  try {
    const parsed: unknown = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed.filter((item) => typeof item === "string") : [];
  } catch {
    return [];
  }
}

function wasNotifiedAcrossTabs(key: string): boolean {
  return readRecentKeys().includes(key);
}

function rememberAcrossTabs(key: string): void {
  const existing = readRecentKeys().filter((entry) => entry !== key);
  existing.push(key);
  writeStorageItem(
    "local",
    RECENT_NOTIFICATIONS_KEY,
    JSON.stringify(existing.slice(-MAX_RECENT_KEYS)),
  );
}

async function isAnyTabFocused(isLocallyFocused: () => boolean): Promise<boolean> {
  if (isLocallyFocused()) return true;
  const locks = hostWindow().navigator.locks;
  if (!locks) return false;
  try {
    return await locks.request(APP_FOCUS_LOCK, { mode: "exclusive", ifAvailable: true }, (lock) => {
      return lock === null;
    });
  } catch {
    return false;
  }
}

/**
 * Web host implementation of the notification chime. Encapsulates audio playback, autoplay
 * unlocking, window focus tracking, and multi-tab coordination so callers in `scopes/` remain
 * free of DOM and browser APIs.
 */
export function useNotificationChime(): NotificationChime {
  const visibility = useDocumentVisibility();
  const focused = Cell.source(false);
  const notifiedLocally = new Set<string>();
  let audio: HTMLAudioElement | null = null;
  let unlocked = false;
  let disposed = false;
  let lastPlayedAt = 0;

  const isLocallyFocused = () =>
    visibility.peek() === "visible" && hostWindow().document.hasFocus();

  const ensureAudio = (): HTMLAudioElement | null => {
    if (disposed) return null;
    if (audio !== null) return audio;
    const AudioCtor = hostWindow().Audio;
    if (!AudioCtor) return null;
    audio = new AudioCtor(chimeUrl);
    audio.preload = "auto";
    return audio;
  };

  const unlock = () => {
    if (disposed || unlocked) return;
    const current = ensureAudio();
    if (current === null) return;
    current.muted = true;
    void current.play().then(
      () => {
        current.pause();
        current.currentTime = 0;
        current.muted = false;
        unlocked = true;
      },
      () => {
        current.muted = false;
      },
    );
  };

  const playAudio = async (): Promise<boolean> => {
    if (disposed) return false;
    const current = ensureAudio();
    if (current === null) return false;
    current.muted = false;
    current.currentTime = 0;
    try {
      await current.play();
      unlocked = true;
      return true;
    } catch {
      return false;
    }
  };

  const rememberLocal = (key: string) => {
    notifiedLocally.add(key);
    if (notifiedLocally.size <= MAX_RECENT_KEYS) return;
    const oldest = notifiedLocally.values().next().value;
    if (oldest !== undefined) notifiedLocally.delete(oldest);
  };

  // Hold the shared focus lock while this tab owns focus; `derivedAsync` aborts the previous
  // signal automatically whenever `focused` flips to false, releasing the lock.
  Cell.derivedAsync(async (get, signal) => {
    if (!get(focused)) return;
    const locks = hostWindow().navigator.locks;
    if (!locks) return;
    try {
      await locks.request(APP_FOCUS_LOCK, { mode: "shared", signal }, () => {
        if (signal.aborted) return;
        return new Promise<void>((resolve) => {
          signal.addEventListener("abort", () => resolve(), { once: true });
        });
      });
    } catch {
      // Aborted when focus changed or unavailable in this environment.
    }
  });

  const syncFocus = () => {
    focused.set(!disposed && isLocallyFocused());
  };

  const clearFocus = () => {
    focused.set(false);
  };

  const notify = async (key: string) => {
    if (disposed || notifiedLocally.has(key) || isLocallyFocused()) return;

    const tryPlay = async () => {
      if (disposed || notifiedLocally.has(key)) return;
      if (await isAnyTabFocused(isLocallyFocused)) return;
      if (wasNotifiedAcrossTabs(key)) {
        rememberLocal(key);
        return;
      }
      if (Date.now() - lastPlayedAt < MIN_CHIME_INTERVAL_MS) {
        rememberLocal(key);
        return;
      }
      if (await playAudio()) {
        lastPlayedAt = Date.now();
        rememberLocal(key);
        rememberAcrossTabs(key);
      }
    };

    const locks = hostWindow().navigator.locks;
    if (!locks) {
      await tryPlay();
      return;
    }
    try {
      await locks.request(NOTIFY_LOCK, { mode: "exclusive" }, tryPlay);
    } catch {
      await tryPlay();
    }
  };

  // Prime audio playback on the first user interaction so background chimes pass autoplay rules.
  useWindowEventListener("pointerdown", unlock, { capture: true, passive: true });
  useWindowEventListener("keydown", unlock, { capture: true, passive: true });
  useWindowEventListener("focus", syncFocus);
  useWindowEventListener("blur", syncFocus);
  useWindowEventListener("pagehide", clearFocus);
  visibility.listen(syncFocus);

  onSetup(() => {
    syncFocus();
    return () => {
      disposed = true;
      focused.set(false);
      if (audio !== null) {
        audio.pause();
        audio.src = "";
        audio = null;
      }
    };
  });

  return { notify };
}
