export type ShortcutScope = 'modal' | 'editor' | 'vim' | 'global';
const precedence: ShortcutScope[] = ['modal', 'editor', 'vim', 'global'];
export interface Shortcut { key: string; scope: ShortcutScope; handler: (event: KeyboardEvent) => void; capture?: boolean; description?: string; }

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
