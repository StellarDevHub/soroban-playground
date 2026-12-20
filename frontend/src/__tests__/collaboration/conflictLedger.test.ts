import { ConflictLedger, rangesOverlap } from "../../collaboration/conflictLedger";

describe("collaboration conflict ledger", () => {
  it("detects overlapping line ranges", () => {
    expect(rangesOverlap({ startLine: 2, endLine: 4 }, { startLine: 4, endLine: 6 })).toBe(true);
  });

  it("keeps an auditable decision for each update", () => {
    const ledger = new ConflictLedger();
    ledger.record({ id: "r1", path: "lib.rs", startLine: 3, endLine: 5, author: "peer-a", updateId: "u1" });
    expect(ledger.acknowledge("r1", "manual")?.updateId).toBe("u1");
    expect(ledger.getDecisions()).toHaveLength(1);
  });
});
