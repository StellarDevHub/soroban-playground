/// <reference lib="webworker" />

import { createRustLanguageServer } from "../lib/rustLanguageServer";

const workerScope = self as DedicatedWorkerGlobalScope;

workerScope.onmessage = (event: MessageEvent) => {
  const connection = event.data as { type?: unknown; port?: MessagePort };
  if (connection?.type !== "connect" || !connection.port) return;

  const port = connection.port;
  const languageServer = createRustLanguageServer((message) =>
    port.postMessage(message),
  );
  port.onmessage = (messageEvent: MessageEvent) => {
    languageServer.handleMessage(messageEvent.data);
  };
  port.start();
};
