/**
 * backend/tests/compilerService.test.js
 *
 * Issue #2365 — structured first-divergent-section mismatch reporting for
 * source-to-WASM reproducibility verification. These are synthetic,
 * hand-built WASM byte buffers (not a real compiled contract — a golden
 * rebuild fixture needs an actual toolchain run, which this environment
 * cannot do); they exist purely to exercise the section-walking and
 * diff logic deterministically.
 */

import {
  walkWasmSections,
  buildWasmMismatchReport,
} from '../src/services/compiler/compilerService.js';

const WASM_HEADER = Buffer.from([0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00]);

// section id 1 ("type"), size 0, empty payload.
const EMPTY_TYPE_SECTION = Buffer.from([1, 0]);

function codeSection(byte) {
  // section id 10 ("code"), size 1, one payload byte.
  return Buffer.from([10, 1, byte]);
}

describe('compilerService — WASM section walking and mismatch reporting', () => {
  test('walkWasmSections parses section id, name, offset, and length in order', () => {
    const wasm = Buffer.concat([WASM_HEADER, EMPTY_TYPE_SECTION, codeSection(0xaa)]);
    const sections = walkWasmSections(wasm);

    expect(sections).toHaveLength(2);
    expect(sections[0]).toMatchObject({ index: 0, sectionId: 1, name: 'type', byteLength: 0 });
    expect(sections[1]).toMatchObject({ index: 1, sectionId: 10, name: 'code', byteLength: 1 });
  });

  test('buildWasmMismatchReport reports matched:true for byte-identical binaries', () => {
    const wasm = Buffer.concat([WASM_HEADER, EMPTY_TYPE_SECTION, codeSection(0xaa)]);
    const report = buildWasmMismatchReport(wasm, Buffer.from(wasm));

    expect(report.matched).toBe(true);
    expect(report.firstDivergence).toBeNull();
  });

  test('buildWasmMismatchReport localizes a divergence to the first differing section, not just "mismatch"', () => {
    const local = Buffer.concat([WASM_HEADER, EMPTY_TYPE_SECTION, codeSection(0xaa)]);
    const onChain = Buffer.concat([WASM_HEADER, EMPTY_TYPE_SECTION, codeSection(0xbb)]);

    const report = buildWasmMismatchReport(local, onChain);

    expect(report.matched).toBe(false);
    expect(report.firstDivergence.index).toBe(1);
    expect(report.firstDivergence.local.name).toBe('code');
    expect(report.firstDivergence.onChain.name).toBe('code');
    // The identical leading "type" section must not be flagged.
    expect(report.comparisons[0].matched).toBe(true);
  });

  test('buildWasmMismatchReport flags a structural mismatch when one binary has an extra trailing section', () => {
    const local = Buffer.concat([WASM_HEADER, EMPTY_TYPE_SECTION]);
    const onChain = Buffer.concat([WASM_HEADER, EMPTY_TYPE_SECTION, codeSection(0xaa)]);

    const report = buildWasmMismatchReport(local, onChain);

    expect(report.matched).toBe(false);
    expect(report.firstDivergence.index).toBe(1);
    expect(report.firstDivergence.structuralMismatch).toBe(true);
    expect(report.firstDivergence.local).toBeNull();
    expect(report.firstDivergence.onChain).toMatchObject({ name: 'code' });
  });
});
