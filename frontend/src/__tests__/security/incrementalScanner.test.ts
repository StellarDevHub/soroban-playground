import { IncrementalSecurityScanner } from "../../lib/security/incrementalScanner";

describe("incremental security scanner", () => {
  it("cancels a stale scan callback", () => {
    jest.useFakeTimers();
    const scanner = new IncrementalSecurityScanner(10);
    const callback = jest.fn();
    const cancel = scanner.scan("pub fn old() {}", callback);
    cancel();
    jest.advanceTimersByTime(20);
    expect(callback).not.toHaveBeenCalled();
    scanner.dispose();
    jest.useRealTimers();
  });
});
