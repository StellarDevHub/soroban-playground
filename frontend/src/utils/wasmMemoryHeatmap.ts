export const WASM_PAGE_BYTES = 64 * 1024;
export const SOROBAN_MEMORY_PAGE_COUNT = 4;
export const SOROBAN_MEMORY_CEILING_BYTES = 4 * WASM_PAGE_BYTES;
export const SOROBAN_MEMORY_WARNING_RATIO = 0.8;
export const SOROBAN_MEMORY_WARNING_BYTES =
  SOROBAN_MEMORY_CEILING_BYTES * SOROBAN_MEMORY_WARNING_RATIO;

export type MemoryPressureLevel = "normal" | "warning" | "critical";
export type MemorySegmentKey = "static" | "stack" | "heap" | "unallocated";

export interface MemorySegment {
  key: MemorySegmentKey;
  label: string;
  bytes: number;
  /** Percentage of the 256 KiB Soroban ceiling, not of the WASM file size. */
  percentage: number;
  color: readonly [number, number, number];
}

export interface PagedMemorySegment extends MemorySegment {
  pages: number;
  roundingErrorBytes: number;
}

export interface MemoryGrowthSnapshot {
  at: number;
  estimatedBytes: number;
  actualBytes?: number;
}

export interface MemoryGrowthProjection {
  projectedBytes: number;
  ceilingBytes: number;
  confidence: "estimated" | "measured" | "insufficient-data";
  ceilingBreached: boolean;
  observedErrorBytes?: number;
}

/** Linear projection of measured/estimated profile growth toward the ceiling. */
export function projectMemoryGrowth(
  snapshots: readonly MemoryGrowthSnapshot[],
  at: number = Date.now(),
): MemoryGrowthProjection {
  if (snapshots.length === 0) {
    return { projectedBytes: 0, ceilingBytes: SOROBAN_MEMORY_CEILING_BYTES, confidence: "insufficient-data", ceilingBreached: false };
  }
  const values = snapshots.map((snapshot) => snapshot.actualBytes ?? snapshot.estimatedBytes);
  const measured = snapshots.some((snapshot) => snapshot.actualBytes !== undefined);
  if (snapshots.length < 2) {
    const projectedBytes = values[0]!;
    return { projectedBytes, ceilingBytes: SOROBAN_MEMORY_CEILING_BYTES, confidence: measured ? "measured" : "insufficient-data", ceilingBreached: projectedBytes >= SOROBAN_MEMORY_CEILING_BYTES };
  }
  const first = snapshots[0]!;
  const last = snapshots[snapshots.length - 1]!;
  const slope = (values[values.length - 1]! - values[0]!) / Math.max(1, last.at - first.at);
  const projectedBytes = Math.max(0, values[values.length - 1]! + slope * Math.max(0, at - last.at));
  const observedErrorBytes = snapshots.every((snapshot) => snapshot.actualBytes !== undefined)
    ? Math.abs((snapshots.at(-1)!.actualBytes ?? 0) - snapshots.at(-1)!.estimatedBytes)
    : undefined;
  return { projectedBytes, ceilingBytes: SOROBAN_MEMORY_CEILING_BYTES, confidence: measured ? "measured" : "estimated", ceilingBreached: projectedBytes >= SOROBAN_MEMORY_CEILING_BYTES, ...(observedErrorBytes === undefined ? {} : { observedErrorBytes }) };
}

export function roundToWasmPages(bytes: number): number {
  return Math.max(0, Math.ceil(Math.max(0, bytes) / WASM_PAGE_BYTES));
}

/** Page-rounded view used when comparing estimates to instrumented WASM growth. */
export function buildPagedMemorySegments(profile: WasmMemoryProfile): PagedMemorySegment[] {
  const base = buildMemorySegments(profile);
  const pages = base.map((segment) => roundToWasmPages(segment.bytes));
  const allocated = Math.min(SOROBAN_MEMORY_PAGE_COUNT, pages.slice(0, 3).reduce((sum, value) => sum + value, 0));
  const normalized = [...pages];
  normalized[3] = Math.max(0, SOROBAN_MEMORY_PAGE_COUNT - allocated);
  return base.map((segment, index) => ({
    ...segment,
    bytes: normalized[index]! * WASM_PAGE_BYTES,
    pages: normalized[index]!,
    percentage: Number(((normalized[index]! / SOROBAN_MEMORY_PAGE_COUNT) * 100).toFixed(1)),
    roundingErrorBytes: normalized[index]! * WASM_PAGE_BYTES - segment.bytes,
  }));
}

const SEGMENT_META: Record<
  MemorySegmentKey,
  { label: string; color: readonly [number, number, number] }
> = {
  static: { label: "Static Data", color: [251, 113, 133] },
  stack: { label: "Call Stack", color: [251, 191, 36] },
  heap: { label: "Dynamic Heap", color: [52, 211, 153] },
  unallocated: { label: "Unallocated", color: [30, 41, 59] },
};

export function formatMemoryBytes(value: number | null): string {
  if (value === null) return "n/a";
  if (value < 1024) return `${value} B`;
  if (value < 1024 * 1024) return `${(value / 1024).toFixed(2)} KB`;
  return `${(value / (1024 * 1024)).toFixed(2)} MB`;
}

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
