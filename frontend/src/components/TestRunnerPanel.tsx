"use client";
import { useMemo, useState } from "react";
import { createCargoParser, parseCargoChunk, type CargoParserState } from "@/utils/cargoOutputParser";

export function TestRunnerPanel({ output = "" }: { output?: string }) {
  const [stream, setStream] = useState(output);
  const parsed: CargoParserState = useMemo(() => parseCargoChunk(createCargoParser(), stream), [stream]);
  return <section aria-label="Cargo test runner" data-testid="test-runner-panel"><textarea aria-label="Cargo output stream" value={stream} onChange={(event) => setStream(event.target.value)} /><ul>{parsed.results.map((result) => <li key={result.name}>{result.name}: {result.status}{result.stdout.length > 0 && <pre>{result.stdout.join("\n")}</pre>}</li>)}</ul></section>;
}
