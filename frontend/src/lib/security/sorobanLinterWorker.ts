import { scanContractSecurity } from "./sorobanLinter";

export interface LinterWorkerRequest { source: string; version: number; }
export interface LinterWorkerResponse { version: number; report: ReturnType<typeof scanContractSecurity>; }

const scope = typeof self === "undefined" ? null : self as unknown as Worker;
scope?.addEventListener("message", (event: MessageEvent<LinterWorkerRequest>) => {
  const { source, version } = event.data;
  const response: LinterWorkerResponse = { version, report: scanContractSecurity(source) };
  scope.postMessage(response);
});
