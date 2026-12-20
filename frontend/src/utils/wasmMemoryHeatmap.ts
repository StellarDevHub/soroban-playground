import type { WasmMemoryProfile } from "./wasmInspector";

/** Soroban linear memory is capped at four 64 KiB WebAssembly pages. */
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

export function heapBytesFor(profile: WasmMemoryProfile): number {
  return Math.max(0, profile.heapMaxBytes ?? profile.heapMinBytes ?? 0);
}

/** Estimated peak linear memory used by a contract during simulation. */
export function estimateLinearMemoryBytes(profile: WasmMemoryProfile): number {
  return Math.max(
    0,
    profile.staticDataBytes + profile.stackEstimateBytes + heapBytesFor(profile),
  );
}

export function getMemoryPressure(bytes: number): MemoryPressureLevel {
  if (bytes >= SOROBAN_MEMORY_CEILING_BYTES) return "critical";
  if (bytes >= SOROBAN_MEMORY_WARNING_BYTES) return "warning";
  return "normal";
}

/**
 * Builds the four segments of Soroban linear memory. Bytes are clamped to the
 * ceiling so a profile that already breaches it still produces a valid map.
 */
export function buildMemorySegments(
  profile: WasmMemoryProfile,
): MemorySegment[] {
  const cappedUsage = Math.min(
    estimateLinearMemoryBytes(profile),
    SOROBAN_MEMORY_CEILING_BYTES,
  );

  const staticBytes = Math.min(
    Math.max(0, profile.staticDataBytes),
    cappedUsage,
  );
  const stackBytes = Math.min(
    Math.max(0, profile.stackEstimateBytes),
    cappedUsage - staticBytes,
  );
  const heapBytes = Math.min(heapBytesFor(profile), cappedUsage - staticBytes - stackBytes);
  const unallocatedBytes = SOROBAN_MEMORY_CEILING_BYTES - cappedUsage;

  const sizes: Array<[MemorySegmentKey, number]> = [
    ["static", staticBytes],
    ["stack", stackBytes],
    ["heap", heapBytes],
    ["unallocated", unallocatedBytes],
  ];

  return sizes.map(([key, bytes]) => ({
    key,
    label: SEGMENT_META[key].label,
    bytes,
    percentage: Number(
      ((bytes / SOROBAN_MEMORY_CEILING_BYTES) * 100).toFixed(1),
    ),
    color: SEGMENT_META[key].color,
  }));
}
