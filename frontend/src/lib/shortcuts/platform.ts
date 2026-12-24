export type ShortcutScope = 'modal' | 'editor' | 'vim' | 'global';
const precedence: ShortcutScope[] = ['modal', 'editor', 'vim', 'global'];
export interface Shortcut { key: string; scope: ShortcutScope; handler: (event: KeyboardEvent) => void; capture?: boolean; description?: string; }

/**
 * Platform detection, key chord normalization, and cross-platform key matching.
 *
 * Dynamically binds Cmd on macOS and Ctrl on Windows/Linux, resolving the
 * issue where hardcoded Cmd shortcuts break on non-Apple systems (#2077).
 */

import type { PlatformType } from "@/types/shortcuts";
import type { ShortcutItem, ShortcutScope } from "@/types/shortcuts";

const SCOPE_PRIORITY: Record<ShortcutScope, number> = { global: 0, vim: 1, editor: 2, modal: 3 };

export interface ShortcutContext {
  modalOpen?: boolean;
  editorFocused?: boolean;
  vimMode?: boolean;
  composing?: boolean;
}

/** Resolve one chord using explicit modal > editor > vim > global precedence. */
export function resolveScopedShortcut(
  event: KeyboardEvent,
  items: readonly ShortcutItem[],
  context: ShortcutContext,
  isMacOverride?: boolean,
): ShortcutItem | null {
  if (event.isComposing || context.composing) return null;
  const active = new Set<ShortcutScope>(["global"]);
  if (context.vimMode) active.add("vim");
  if (context.editorFocused) active.add("editor");
  if (context.modalOpen) active.add("modal");
  return [...items]
    .filter((item) => active.has(item.scope ?? "global"))
    .sort((a, b) => SCOPE_PRIORITY[b.scope ?? "global"] - SCOPE_PRIORITY[a.scope ?? "global"])
    .find((item) => matchesShortcut(event, item.customKey || item.defaultKey, isMacOverride)) ?? null;
}

export class ShortcutRegistry {
  private readonly items = new Map<string, ShortcutItem>();
  register(item: ShortcutItem): () => void {
    const duplicate = [...this.items.values()].find(
      (existing) => (existing.scope ?? "global") === (item.scope ?? "global") &&
        (existing.customKey || existing.defaultKey).toLowerCase() === (item.customKey || item.defaultKey).toLowerCase(),
    );
    if (duplicate && typeof console !== "undefined") console.warn(`Shortcut conflict: ${item.id} conflicts with ${duplicate.id}`);
    this.items.set(item.id, item);
    return () => this.items.delete(item.id);
  }
  resolve(event: KeyboardEvent, context: ShortcutContext, isMacOverride?: boolean): ShortcutItem | null {
    return resolveScopedShortcut(event, [...this.items.values()], context, isMacOverride);
  }
}

export const MODIFIER_KEYS = new Set([
  "Shift",
  "Control",
  "Alt",
  "Meta",
  "AltGraph",
  "CapsLock",
  "NumLock",
  "ScrollLock",
  "OS",
]);

/**
 * Checks if the current operating environment is an Apple platform (macOS/iOS).
 * Supports explicit override for deterministic testing across platforms.
 */
export function isApplePlatform(override?: boolean): boolean {
  if (typeof override === "boolean") return override;
  if (typeof window === "undefined" || typeof navigator === "undefined") {
    return false;
  }
  const platform =
    (navigator as { userAgentData?: { platform?: string } }).userAgentData
      ?.platform ??
    navigator.platform ??
    navigator.userAgent ??
    "";
  return /mac|iphone|ipad|ipod/i.test(platform);
export function normalizeShortcut(event: Pick<KeyboardEvent, 'key' | 'ctrlKey' | 'metaKey' | 'altKey' | 'shiftKey'>): string {
  const modifiers = [event.metaKey ? 'mod' : '', event.ctrlKey && !event.metaKey ? 'ctrl' : '', event.altKey ? 'alt' : '', event.shiftKey ? 'shift' : ''].filter(Boolean);
  return [...modifiers, event.key.toLowerCase()].join('+');
}

export class ShortcutRegistry {
  private readonly entries: Shortcut[] = [];
  register(shortcut: Shortcut): () => void {
    if (this.entries.some((item) => item.key === shortcut.key && item.scope === shortcut.scope) && process.env.NODE_ENV !== 'production') console.warn(`Shortcut conflict: ${shortcut.scope}:${shortcut.key}`);
    this.entries.push(shortcut);
    return () => { const index = this.entries.indexOf(shortcut); if (index >= 0) this.entries.splice(index, 1); };
  }
  resolve(key: string, activeScopes: ShortcutScope[]): Shortcut | undefined {
    return precedence.map((scope) => activeScopes.includes(scope) ? this.entries.find((item) => item.scope === scope && item.key === key) : undefined).find(Boolean);
  }
  dispatch(event: KeyboardEvent, activeScopes: ShortcutScope[]): boolean {
    if (event.isComposing || (event as KeyboardEvent & { keyCode?: number }).keyCode === 229) return false;
    const shortcut = this.resolve(normalizeShortcut(event), activeScopes);
    if (!shortcut) return false;
    shortcut.handler(event); if (shortcut.capture !== false) event.preventDefault(); return true;
  }
  list() { return [...this.entries].sort((a, b) => precedence.indexOf(a.scope) - precedence.indexOf(b.scope)); }
}

export const shortcutRegistry = new ShortcutRegistry();
