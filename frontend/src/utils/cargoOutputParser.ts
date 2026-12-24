export type CargoTestStatus = 'running' | 'passed' | 'failed' | 'ignored';
export interface CargoTestResult { name: string; status: CargoTestStatus; stdout: string[]; panic: string[]; kind: 'unit' | 'doc' | 'bench'; }
export interface CargoParserState { results: CargoTestResult[]; current: CargoTestResult | null; section: CargoTestResult['kind']; summary: string[]; }

export function createCargoParser(): CargoParserState { return { results: [], current: null, section: 'unit', summary: [] }; }

function finish(state: CargoParserState) {
  if (!state.current) return;
  state.results = [...state.results.filter((item) => item.name !== state.current?.name), state.current];
  state.current = null;
}

/** Incrementally consumes arbitrary chunks; incomplete final lines remain buffered by the caller. */
export function parseCargoChunk(state: CargoParserState, chunk: string): CargoParserState {
  const next = { ...state, results: [...state.results], summary: [...state.summary], current: state.current ? { ...state.current, stdout: [...state.current.stdout], panic: [...state.current.panic] } : null };
  for (const line of chunk.split(/\r?\n/)) {
    const marker = line.match(/^---- (.+) stdout ----$/);
    if (marker) {
      if (/^Doc-tests?/.test(marker[1])) next.section = 'doc';
      const name = marker[1].replace(/^(?:test )?/, '').trim();
      next.current = next.results.find((item) => item.name === name) ?? { name, status: 'running', stdout: [], panic: [], kind: next.section };
      continue;
    }
    const result = line.match(/^test (.+) \.\.\. (ok|FAILED|ignored)$/);
    if (result) {
      finish(next);
      next.results.push({ name: result[1], status: result[2] === 'ok' ? 'passed' : result[2] === 'ignored' ? 'ignored' : 'failed', stdout: [], panic: [], kind: next.section });
      continue;
    }
    if (/^running \d+ tests?/.test(line)) { next.summary.push(line); continue; }
    if (/^test result:/.test(line) || /^Doc-tests?/.test(line)) { next.summary.push(line); continue; }
    if (next.current && line.trim()) {
      if (/panicked at|stack backtrace|^\s*\d+:/.test(line)) next.current.panic.push(line);
      else next.current.stdout.push(line);
    }
  }
  return next;
}

export function parseCargoOutput(output: string): CargoTestResult[] { const state = parseCargoChunk(createCargoParser(), output); finish(state); return state.results; }
