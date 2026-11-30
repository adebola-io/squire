import { type AsyncCell, Cell, createScope, useScopeContext } from "retend";
import type { JSX } from "retend/jsx-runtime";

import { getBrowserSettings } from "@/platform/desktopClient";
import type { BrowserSettingsResponse } from "@/platform/desktopClient";
import type { DeviceId } from "@/platform/deviceScope";

interface RefreshOptions {
  /** Bypass cached browser detection. */
  redetect?: boolean;
}

interface BrowserSettingsState {
  /**
   * Retain the last successful settings during refreshes and expose failures through
   * `settings.error`. Null before the first successful read.
   */
  settings: AsyncCell<BrowserSettingsResponse | null>;
  /** Refetch settings and cancel the previous request. */
  refresh: (options?: RefreshOptions) => void;
}

const BrowserSettingsScope = createScope<BrowserSettingsState>("BrowserSettings");

interface BrowserSettingsProviderProps {
  /** The computer whose browsers these are. */
  device: Cell<DeviceId>;
  children: JSX.Children;
}

/**
 * Load one computer's browser settings. Detect its installed browsers on the first read and use
 * that cached detection for later reads.
 */
export function BrowserSettingsProvider(props: BrowserSettingsProviderProps) {
  const { device, children } = props;
  const detected = new Set<DeviceId>();
  let redetect = false;
  const settings = Cell.derivedAsync(
    async (get, signal): Promise<BrowserSettingsResponse | null> => {
      const target = get(device);
      const detect = redetect || !detected.has(target);
      redetect = false;
      detected.add(target);
      return await getBrowserSettings(target, signal, detect);
    },
  );
  const refresh = (options: RefreshOptions = {}) => {
    redetect = options.redetect ?? false;
    settings.revalidate();
  };

  const browserSettingsValue = { settings, refresh };

  return (
    <BrowserSettingsScope.Provider value={browserSettingsValue}>
      {children}
    </BrowserSettingsScope.Provider>
  );
}

export function useBrowserSettingsState() {
  return useScopeContext(BrowserSettingsScope);
}
