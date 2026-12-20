import { observeTheme } from "./observe";
import { getAppliedTheme, getAppliedTokens } from "./engine";
import type { ThemeMode, ThemeTokens } from "./types";

export interface ThemeTokenSnapshot { id: ThemeMode; version: number; tokens: ThemeTokens; }

/** Reactive token source for canvas, SVG and chart renderers. */
export function createThemeTokenSource(target: Document | null = typeof document === "undefined" ? null : document) {
  let version = 0;
  let snapshot: ThemeTokenSnapshot = { id: getAppliedTheme(target) ?? "dark", version, tokens: getAppliedTokens(target) };
  const listeners = new Set<(snapshot: ThemeTokenSnapshot) => void>();
  const unsubscribe = observeTheme((mode) => {
    version += 1;
    snapshot = { id: mode, version, tokens: getAppliedTokens(target) };
    listeners.forEach((listener) => listener(snapshot));
  }, target);
  return {
    getSnapshot: () => snapshot,
    subscribe: (listener: (snapshot: ThemeTokenSnapshot) => void) => { listeners.add(listener); return () => listeners.delete(listener); },
    destroy: () => { unsubscribe(); listeners.clear(); },
  };
}
