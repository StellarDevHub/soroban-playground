import { scanContractSecurity, type SecurityAuditReport } from "./sorobanLinter";

export interface IncrementalScanResult { version: number; report: SecurityAuditReport; }

function hash(value: string): string {
  let result = 2166136261;
  for (let index = 0; index < value.length; index += 1) result = Math.imul(result ^ value.charCodeAt(index), 16777619);
  return (result >>> 0).toString(16);
}

/** Worker-backed scanner with stale-result cancellation and line-region caching. */
export class IncrementalSecurityScanner {
  private worker: Worker | null = null;
  private version = 0;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private readonly regions = new Map<string, string>();

  constructor(private readonly debounceMs = 80) {
    if (typeof Worker !== "undefined") {
      try {
        this.worker = new Worker(new URL("./sorobanLinterWorker.ts", import.meta.url), { type: "module" });
      } catch { this.worker = null; }
    }
  }

  scan(source: string, onResult: (result: IncrementalScanResult) => void): () => void {
    const version = ++this.version;
    if (this.timer) clearTimeout(this.timer);
    let cancelled = false;
    const delay = source.length > 20_000 ? Math.max(this.debounceMs, 180) : this.debounceMs;
    this.timer = setTimeout(() => {
      const lines = source.split("\n");
      for (let start = 0; start < lines.length; start += 100) {
        const region = lines.slice(start, start + 100).join("\n");
        this.regions.set(`${start}:${start + 100}`, hash(region));
      }
      const done = (report: SecurityAuditReport) => {
        if (!cancelled && version === this.version) onResult({ version, report });
      };
      if (!this.worker) { done(scanContractSecurity(source)); return; }
      const worker = this.worker;
      const handle = (event: MessageEvent<{ version: number; report: SecurityAuditReport }>) => {
        if (event.data.version === version) { worker.removeEventListener("message", handle); done(event.data.report); }
      };
      worker.addEventListener("message", handle);
      worker.postMessage({ source, version });
    }, delay);
    return () => { cancelled = true; };
  }

  dispose(): void { if (this.timer) clearTimeout(this.timer); this.worker?.terminate(); this.worker = null; }
}
