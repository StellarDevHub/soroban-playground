import type { RustLanguageWorkerEndpoint } from "@/lib/rustLanguageWorker";

export function createRustLanguageWorkerTransport(): RustLanguageWorkerEndpoint {
  const worker = new Worker(
    new URL("../workers/rust-analyzer.worker.ts", import.meta.url),
    { type: "module", name: "soroban-rust-language-server" },
  );
  const { port1, port2 } = new MessageChannel();
  const endpoint: RustLanguageWorkerEndpoint = {
    onmessage: null,
    onerror: null,
    onmessageerror: null,
    postMessage: (message) => port1.postMessage(message),
    terminate: () => {
      port1.close();
      worker.terminate();
    },
  };

  port1.onmessage = (event) => endpoint.onmessage?.(event);
  port1.onmessageerror = (event) => endpoint.onmessageerror?.(event);
  worker.onerror = (event) => endpoint.onerror?.(event);
  worker.onmessageerror = (event) => endpoint.onmessageerror?.(event);
  port1.start();

  try {
    worker.postMessage({ type: "connect", port: port2 }, [port2]);
  } catch (error) {
    endpoint.terminate();
    throw error;
  }

  return endpoint;
}
