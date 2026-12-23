// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT

/**
 * Categorized item registry behind the Spotlight palette (issue #1725).
 *
 * While `lib/commandRegistry` (issue #1527) powers the searchable *index*,
 * this module defines the palette's *action surface*: the grouped set of
 * commands a power user reaches for with a keyboard. Five groups are
 * required by the issue — Navigation, Build, Deploy, Wallets and Settings —
 * and every item can carry a default keybinding that the user may rebind.
 *
 * Ranking delegates to `lib/fuzzySearch` (the same scored-subsequence engine
 * the #1527 palette uses), so query characters are scored and the matched
 * indices are kept for highlighting. Results are painted group by group, and
 * the keyboard walks the painted order.
 */

import {
  highlightSegments,
  rankItems,
  type HighlightSegment,
} from "@/lib/fuzzySearch";
import type { NavigationItem } from "@/lib/navigation";
import type { KeyChord } from "@/lib/spotlightKeybindings";

export interface SpotlightUsage { count: number; lastUsedAt: number; }
export type SpotlightUsageMap = Record<string, SpotlightUsage>;
export const SPOTLIGHT_USAGE_STORAGE_KEY = "sp:spotlight-usage";

export function readSpotlightUsage(storage: Storage | null = typeof window === "undefined" ? null : window.localStorage): SpotlightUsageMap {
  if (!storage) return {};
  try { return JSON.parse(storage.getItem(SPOTLIGHT_USAGE_STORAGE_KEY) ?? "{}") as SpotlightUsageMap; } catch { return {}; }
}

export function recordSpotlightUsage(id: string, storage: Storage | null = typeof window === "undefined" ? null : window.localStorage, now = Date.now()): SpotlightUsageMap {
  const usage = readSpotlightUsage(storage);
  const previous = usage[id] ?? { count: 0, lastUsedAt: now };
  const next = { ...usage, [id]: { count: previous.count + 1, lastUsedAt: now } };
  try { storage?.setItem(SPOTLIGHT_USAGE_STORAGE_KEY, JSON.stringify(next)); } catch { /* private mode */ }
  return next;
}

export function resetSpotlightUsage(storage: Storage | null = typeof window === "undefined" ? null : window.localStorage): void {
  try { storage?.removeItem(SPOTLIGHT_USAGE_STORAGE_KEY); } catch { /* private mode */ }
}

function frecencyScore(usage: SpotlightUsage | undefined, now: number): number {
  if (!usage) return 0;
  const ageDays = Math.max(0, now - usage.lastUsedAt) / 86_400_000;
  return Math.log1p(Math.max(0, usage.count)) * Math.exp(-ageDays / 14);
}

/**
 * The groups required by the issue, painted in this order. Build and Deploy
 * come before Settings because they are the high-frequency "keyboard maestro"
 * gestures the palette exists to accelerate.
 */
export const SPOTLIGHT_GROUPS = [
  "Navigation",
  "Build",
  "Deploy",
  "Wallets",
  "Settings",
] as const;

export type SpotlightGroup = (typeof SPOTLIGHT_GROUPS)[number];

export const GROUP_ICON: Record<SpotlightGroup, string> = {
  Navigation: "→",
  Build: "⚒",
  Deploy: "↑",
  Wallets: "◈",
  Settings: "⚙",
};

export interface SpotlightActionContext {
  /** Close the palette and perform `action`. Wired by the component. */
  run: (action: SpotlightAction) => void;
}

export interface SpotlightAction {
  /** Unique, stable id — also the keybinding override key in storage. */
  id: string;
  title: string;
  subtitle?: string;
  group: SpotlightGroup;
  /** Route to navigate to; when set the action is navigational. */
  href?: string;
  /** Imperative work executed when the item has no `href`. */
  action?: () => void;
  keywords?: string[];
  /** Default physical-key chord, e.g. `["Meta", "KeyK"]`. */
  defaultChord?: KeyChord;
}

function routeGroupLabel(item: NavigationItem): string {
  return `${item.description} (${item.href})`;
}

/** Fold the canonical route index into Navigation actions. */
export function buildNavigationActions(
  routes: readonly NavigationItem[],
  options: { currentPath?: string } = {},
): SpotlightAction[] {
  const actions: SpotlightAction[] = [];
  for (const route of routes) {
    // Never offer "navigate to the page you are already on".
    if (options.currentPath && route.href === options.currentPath) continue;
    actions.push({
      id: `nav:${route.href}`,
      title: route.name,
      subtitle: routeGroupLabel(route),
      group: "Navigation",
      href: route.href,
      keywords: [route.href, ...route.keywords],
    });
  }
  return actions;
}

export interface SpotlightResult {
  action: SpotlightAction;
  score: number;
  /** Highlight ranges for `action.title`. */
  indices: number[];
  /** Highlight runs ready to render. */
  segments: HighlightSegment[];
}

const FIELDS = [
  { key: "title", weight: 1, get: (action: SpotlightAction) => [action.title] },
  {
    key: "keywords",
    weight: 0.55,
    get: (action: SpotlightAction) => action.keywords ?? [],
  },
  {
    key: "subtitle",
    weight: 0.4,
    get: (action: SpotlightAction) => [action.subtitle ?? ""],
  },
  { key: "group", weight: 0.3, get: (action: SpotlightAction) => [action.group] },
];

export interface SpotlightSearchIndex {
  search: (query: string, options?: { limit?: number }) => SpotlightResult[];
}

/**
 * Build a character posting index once per action snapshot. Queries use it to
 * discard actions that cannot contain every query character before running the
 * more expensive scored subsequence matcher.
 */
export function createSpotlightSearchIndex(
  actions: readonly SpotlightAction[],
): SpotlightSearchIndex {
  const postings = new Map<string, Set<number>>();
  actions.forEach((action, index) => {
    const searchableText = FIELDS.flatMap((field) => field.get(action))
      .filter((value): value is string => typeof value === "string")
      .join("\n")
      .toLowerCase();
    for (const character of new Set(searchableText)) {
      const entries = postings.get(character);
      if (entries) entries.add(index);
      else postings.set(character, new Set([index]));
    }
  });

  return {
    search(query, options = {}) {
      const tokens = query
        .trim()
        .toLowerCase()
        .split(/\s+/)
        .filter((token) => token.length > 0);
      if (tokens.length === 0) {
        return rankSpotlightActions(actions, "", options);
      }

      let candidates: Set<number> | undefined;
      for (const token of tokens) {
        for (const character of new Set(token)) {
          const posting = postings.get(character);
          if (!posting) return [];
          candidates = candidates
            ? new Set([...candidates].filter((index) => posting.has(index)))
            : new Set(posting);
          if (candidates.size === 0) return [];
        }
      }

      return rankSpotlightActions(
        [...(candidates ?? [])].sort((a, b) => a - b).map((index) => actions[index]),
        query,
        options,
      );
    },
  };
}

/**
 * Rank the registry against a whitespace-separated query. An empty query
 * returns every action in registry order (i.e. grouped), and every returned
 * action carries positive score and highlight segments for the UI.
 */
export function rankSpotlightActions(
  actions: readonly SpotlightAction[],
  query: string,
  options: { limit?: number; usage?: SpotlightUsageMap; now?: number } = {},
): SpotlightResult[] {
  const ranked = rankItems(actions, query.trim(), FIELDS);
  const usage = options.usage ?? {};
  const now = options.now ?? Date.now();
  const results = ranked.map((entry, index) => {
    const searchRank = index + 1;
    const frequentRank = [...ranked].sort((a, b) => frecencyScore(usage[b.item.id], now) - frecencyScore(usage[a.item.id], now)).findIndex((item) => item.item.id === entry.item.id) + 1;
    const fusedRank = 1 / (60 + searchRank) + (frecencyScore(usage[entry.item.id], now) > 0 ? 1 / (60 + frequentRank) : 0);
    return { action: entry.item, score: Math.max(1, entry.score) + fusedRank, indices: entry.indices, segments: highlightSegments(entry.item.title, entry.indices) };
  }).sort((a, b) => b.score - a.score);
  return typeof options.limit === "number"
    ? results.slice(0, options.limit)
    : results;
}

/**
 * Group results for painting while preserving ranked order inside each group.
 * The keyboard walks the flattened output of this function, so what you see is
 * always what the arrow keys walk.
 */
export function groupSpotlightResults(
  results: readonly SpotlightResult[],
): Array<{ group: SpotlightGroup; results: SpotlightResult[] }> {
  const buckets = new Map<SpotlightGroup, SpotlightResult[]>();
  for (const result of results) {
    const bucket = buckets.get(result.action.group);
    if (bucket) bucket.push(result);
    else buckets.set(result.action.group, [result]);
  }
  return SPOTLIGHT_GROUPS.filter((group) => buckets.has(group)).map(
    (group) => ({ group, results: buckets.get(group) as SpotlightResult[] }),
  );
}

/** The painted order for the arrow-key walk. */
export function flattenSpotlightGroups(
  groups: ReadonlyArray<{ results: SpotlightResult[] }>,
): SpotlightResult[] {
  return groups.flatMap((group) => group.results);
}
