export interface ConflictRegion {
  id: string;
  path: string;
  startLine: number;
  endLine: number;
  author: string;
  updateId: string;
  acknowledged: boolean;
  createdAt: number;
}

export interface MergeDecision {
  updateId: string;
  path: string;
  decision: "accepted" | "rejected" | "manual";
  author: string;
  at: number;
}

export interface ConflictDecoration {
  range: { startLineNumber: number; startColumn: 1; endLineNumber: number; endColumn: 1 };
  options: { className: string; hoverMessage: { value: string } };
}

export function rangesOverlap(a: Pick<ConflictRegion, "startLine" | "endLine">, b: Pick<ConflictRegion, "startLine" | "endLine">): boolean {
  return a.startLine <= b.endLine && b.startLine <= a.endLine;
}

export function conflictDecorations(regions: readonly ConflictRegion[]): ConflictDecoration[] {
  return regions.filter((region) => !region.acknowledged).map((region) => ({
    range: { startLineNumber: region.startLine, startColumn: 1, endLineNumber: region.endLine, endColumn: 1 },
    options: {
      className: "sp-crdt-conflict",
      hoverMessage: { value: `Concurrent edit by ${region.author} (${region.updateId})` },
    },
  }));
}

export class ConflictLedger {
  private readonly regions = new Map<string, ConflictRegion>();
  private readonly decisions: MergeDecision[] = [];

  record(region: Omit<ConflictRegion, "acknowledged" | "createdAt">): ConflictRegion {
    const value = { ...region, acknowledged: false, createdAt: Date.now() };
    this.regions.set(value.id, value);
    return value;
  }

  overlapping(path: string, startLine: number, endLine: number): ConflictRegion[] {
    return [...this.regions.values()].filter((region) =>
      !region.acknowledged && region.path === path && rangesOverlap(region, { startLine, endLine }),
    );
  }

  acknowledge(id: string, decision: MergeDecision["decision"]): MergeDecision | null {
    const region = this.regions.get(id);
    if (!region) return null;
    region.acknowledged = true;
    const value: MergeDecision = { updateId: region.updateId, path: region.path, decision, author: region.author, at: Date.now() };
    this.decisions.push(value);
    return value;
  }

  getRegions(): ConflictRegion[] { return [...this.regions.values()]; }
  getDecisions(): MergeDecision[] { return [...this.decisions]; }
}
