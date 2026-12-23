export const WASM_PAGE_BYTES = 64 * 1024;

export interface MemorySegment { name: string; estimatedBytes: number; pages: number; roundedBytes: number; roundingErrorBytes: number; }
export interface MemorySnapshot { timestamp: number; pages: number; actualPages?: number; }
export interface MemoryProjection { currentPages: number; projectedPages: number; ceilingPages: number | null; breachesCeiling: boolean; confidence: { low: number; high: number }; }

export function pagesForBytes(bytes: number): number { return Math.max(0, Math.ceil(Math.max(0, bytes) / WASM_PAGE_BYTES)); }

/** Rounds each segment, then reports the error so the displayed total matches allocated pages. */
export function buildMemoryHeatmap(segments: Array<{ name: string; bytes: number }>, allocatedPages?: number): MemorySegment[] {
  const rows = segments.map(({ name, bytes }) => { const pages = pagesForBytes(bytes); return { name, estimatedBytes: bytes, pages, roundedBytes: pages * WASM_PAGE_BYTES, roundingErrorBytes: pages * WASM_PAGE_BYTES - bytes }; });
  const target = allocatedPages ?? rows.reduce((sum, row) => sum + row.pages, 0);
  if (rows.length && target > rows.reduce((sum, row) => sum + row.pages, 0)) rows[rows.length - 1].pages += target - rows.reduce((sum, row) => sum + row.pages, 0);
  return rows.map((row) => ({ ...row, roundedBytes: row.pages * WASM_PAGE_BYTES, roundingErrorBytes: row.pages * WASM_PAGE_BYTES - row.estimatedBytes }));
}

export function projectMemoryGrowth(snapshots: MemorySnapshot[], ceilingPages: number | null = null, horizon = 5): MemoryProjection {
  const ordered = [...snapshots].sort((a, b) => a.timestamp - b.timestamp);
  const currentPages = ordered.at(-1)?.actualPages ?? ordered.at(-1)?.pages ?? 0;
  const deltas = ordered.slice(1).map((item, index) => (item.actualPages ?? item.pages) - (ordered[index].actualPages ?? ordered[index].pages));
  const avgDelta = deltas.length ? deltas.reduce((sum, delta) => sum + delta, 0) / deltas.length : 0;
  const projectedPages = Math.max(currentPages, Math.ceil(currentPages + avgDelta * horizon));
  const spread = deltas.length > 1 ? Math.ceil(Math.max(...deltas) - Math.min(...deltas)) : 0;
  return { currentPages, projectedPages, ceilingPages, breachesCeiling: ceilingPages != null && projectedPages > ceilingPages, confidence: { low: Math.max(0, projectedPages - spread), high: projectedPages + spread } };
}
