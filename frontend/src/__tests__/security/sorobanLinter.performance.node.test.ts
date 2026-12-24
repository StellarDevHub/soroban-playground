import { performance } from "node:perf_hooks";
import { scanContractSecurity } from "../../lib/security/sorobanLinter";

test("10k-line contract scan stays within the editor budget", () => {
  const source = Array.from({ length: 10_000 }, (_, index) => `pub fn line_${index}() {}`).join("\n");
  const started = performance.now();
  const report = scanContractSecurity(source);
  const elapsed = performance.now() - started;
  expect(report).toBeDefined();
  expect(elapsed).toBeLessThan(1000);
});
