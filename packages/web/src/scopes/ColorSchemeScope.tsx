import { Cell, createScope, useScopeContext } from "retend";
import { useMatchMedia } from "retend-utils/hooks";
import type { JSX } from "retend/jsx-runtime";

import { applyHostColorScheme, readStorageItem, writeStorageItem } from "@/platform/host";

export type ColorScheme = "light" | "dark";
export type AppearancePreference = "system" | ColorScheme;

interface ColorSchemeProviderProps {
  children: JSX.Children;
}

interface AppearanceState {
  preference: Cell<AppearancePreference>;
  setPreference: (next: AppearancePreference) => void;
}

const STORAGE_KEY = "squire.appearance";
const ColorSchemeScope = createScope<Cell<ColorScheme>>("ColorScheme");
const AppearanceScope = createScope<AppearanceState>("Appearance");

function savedPreference(): AppearancePreference {
  const value = readStorageItem("local", STORAGE_KEY);
  return value === "light" || value === "dark" ? value : "system";
}

/** Share the resolved appearance preference between CSS and theme-aware icons. */
export function ColorSchemeProvider(props: ColorSchemeProviderProps) {
  const { children } = props;
  const prefersLight = useMatchMedia("(prefers-color-scheme: light)");
  const preference = Cell.source<AppearancePreference>(savedPreference());
  const scheme = Cell.derived<ColorScheme>(() => {
    const current = preference.get();
    if (current !== "system") return current;
    return prefersLight.get() ? "light" : "dark";
  });

  // Apply saved appearance before rendering children to prevent a system-theme flash.
  applyHostColorScheme(scheme.get());

  const setPreference = (next: AppearancePreference) => {
    if (next === preference.get()) return;
    writeStorageItem("local", STORAGE_KEY, next === "system" ? null : next);
    preference.set(next);
  };

  scheme.listen(applyHostColorScheme);

  const appearanceValue = { preference, setPreference };

  return (
    <ColorSchemeScope.Provider value={scheme}>
      <AppearanceScope.Provider value={appearanceValue}>{children}</AppearanceScope.Provider>
    </ColorSchemeScope.Provider>
  );
}

export function useColorScheme(): Cell<ColorScheme> {
  return useScopeContext(ColorSchemeScope);
}

export function useAppearancePreference(): AppearanceState {
  return useScopeContext(AppearanceScope);
}
