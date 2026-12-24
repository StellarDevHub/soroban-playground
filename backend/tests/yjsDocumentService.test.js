/**
 * backend/tests/yjsDocumentService.test.js
 *
 * Issue #2364 — snapshot compaction and corruption recovery for
 * collaborative Yjs documents. Covers: the update log being pruned once it
 * crosses the size threshold without breaking a client's incremental sync
 * (resyncRequired instead of a silently-incomplete update list), and
 * reconstructing a document from an update log that contains one
 * deliberately corrupted (checksum-mismatched) row.
 */

import { jest } from '@jest/globals';
import * as Y from 'yjs';

let mockDb = null;

jest.mock('../src/database/connection.js', () => ({
  initializeDatabase: async () => {
    const sqlite3 = require('sqlite3');
    const { open } = require('sqlite');
    const fs = require('fs/promises');
    const path = require('path');
    if (mockDb) return mockDb;
    mockDb = await open({
      filename: ':memory:',
      driver: sqlite3.Database,
    });

    const schemaPath = path.resolve(__dirname, '../src/database/schema.sql');
    const schema = await fs.readFile(schemaPath, 'utf-8');
    await mockDb.exec(schema);

    return mockDb;
  },
  getDatabase: () => {
    if (!mockDb) {
      throw new Error(
        'Database not initialized. Call initializeDatabase() first.'
      );
    }
    return mockDb;
  },
  closeDatabase: async () => {
    if (mockDb) {
      await mockDb.close();
      mockDb = null;
    }
  },
}));

const { initializeDatabase, closeDatabase } = require('../src/database/connection.js');
const {
  applyYjsUpdate,
  getYjsUpdatesSince,
  getYjsDocumentState,
  compactYjsDocumentUpdatesIfNeeded,
  verifyAndRepairYjsDocument,
} = require('../src/services/yjsDocumentService.js');

/**
 * Creates a client-side Y.Doc and a function that appends text to a named
 * field and returns the resulting incremental update (base64) — the way a
 * real collaborator's successive edits are captured and sent one at a
 * time, via Yjs's own 'update' event rather than diffing full documents.
 */
function makeIncrementalClient() {
  const doc = new Y.Doc();
  return {
    doc,
    appendUpdate(chunk, field = 'body') {
      const text = doc.getText(field);
      let captured = null;
      const onUpdate = (update) => {
        captured = update;
      };
      doc.on('update', onUpdate);
      text.insert(text.length, chunk);
      doc.off('update', onUpdate);
      return Buffer.from(captured).toString('base64');
    },
  };
}

describe('yjsDocumentService — snapshot compaction and corruption recovery', () => {
  beforeAll(async () => {
    await initializeDatabase();
  });

  afterAll(async () => {
    await closeDatabase();
  });

  const PROJECT = 'proj-1';

  test('compaction prunes old rows but a caller requesting a pruned range gets resyncRequired instead of a silently-incomplete list', async () => {
    const docId = 'compaction-doc';
    const client = makeIncrementalClient();
    for (let i = 0; i < 520; i++) {
      await applyYjsUpdate(PROJECT, docId, client.appendUpdate('a'));
    }

    // Opportunistic compaction inside applyYjsUpdate should already have
    // fired once the log crossed the threshold; call it again directly to
    // make the behavior deterministic regardless of the exact threshold
    // boundary hit above.
    await compactYjsDocumentUpdatesIfNeeded(PROJECT, docId);

    const state = await getYjsDocumentState(PROJECT, docId);
    expect(state.updatedAt).toBeTruthy();

    // A client that was already far behind (sinceId = 0) must be told to
    // resync from the snapshot, not handed an update list that starts
    // mid-history and silently produces a wrong document.
    const stale = await getYjsUpdatesSince(PROJECT, docId, 0);
    expect(stale.resyncRequired).toBe(true);
    expect(stale.updates).toEqual([]);
    expect(stale.compactedThroughId).toBeGreaterThan(0);

    // A client that is caught up to at least the compaction watermark can
    // still sync incrementally.
    const current = await getYjsUpdatesSince(
      PROJECT,
      docId,
      stale.compactedThroughId
    );
    expect(current.resyncRequired).toBe(false);
  });

  test('verifyAndRepairYjsDocument recovers to the last-good state when one update row is corrupted', async () => {
    const docId = 'corruption-doc';
    const client = makeIncrementalClient();

    // Three independent text fields rather than one chained field: a
    // Yjs insert's CRDT origin only ever points at another insert within
    // the SAME shared type, so skipping the update that populated noteA
    // below cannot leave noteB/noteC's inserts referencing a now-missing
    // predecessor — the repair test only needs to prove the corrupted row
    // is skipped and the rest still reconstruct, not exercise same-field
    // causal-chain recovery (a materially different, out-of-scope case).
    const r1 = await applyYjsUpdate(PROJECT, docId, client.appendUpdate('hello', 'noteA'));
    await applyYjsUpdate(PROJECT, docId, client.appendUpdate('world', 'noteB'));
    await applyYjsUpdate(PROJECT, docId, client.appendUpdate('!', 'noteC'));

    // Deliberately corrupt the first update row's stored payload without
    // touching its checksum column, simulating bit rot / a bad write.
    const db = mockDb;
    await db.run(
      'UPDATE yjs_document_updates SET update_data = ? WHERE project_id = ? AND document_id = ? AND update_data = ?',
      ['not-the-real-update-data', PROJECT, docId, r1.update]
    );

    const report = await verifyAndRepairYjsDocument(PROJECT, docId);

    expect(report.totalUpdates).toBe(3);
    expect(report.appliedCount).toBe(2);
    expect(report.skippedUpdates).toHaveLength(1);
    expect(report.skippedUpdates[0].reason).toBe('checksum_mismatch');
    expect(report.recovered).toBe(false);

    // The two valid updates still reconstruct correctly even though the
    // first row in the log was unreadable.
    const recoveredDoc = new Y.Doc();
    Y.applyUpdate(
      recoveredDoc,
      Buffer.from(report.recoveredSnapshot, 'base64')
    );
    expect(recoveredDoc.getText('noteA').toString()).toBe('');
    expect(recoveredDoc.getText('noteB').toString()).toBe('world');
    expect(recoveredDoc.getText('noteC').toString()).toBe('!');
  });

  test('verifyAndRepairYjsDocument with persist:true overwrites the stored snapshot with the recovered state', async () => {
    const docId = 'corruption-persist-doc';
    const client = makeIncrementalClient();
    await applyYjsUpdate(PROJECT, docId, client.appendUpdate('ok'));

    const report = await verifyAndRepairYjsDocument(PROJECT, docId, {
      persist: true,
    });
    expect(report.persisted).toBe(true);

    const state = await getYjsDocumentState(PROJECT, docId);
    expect(state.snapshot).toBe(report.recoveredSnapshot);
  });

  test('a clean update log with no corruption reports fully recovered with nothing skipped', async () => {
    const docId = 'clean-doc';
    const client = makeIncrementalClient();
    await applyYjsUpdate(PROJECT, docId, client.appendUpdate('clean'));

    const report = await verifyAndRepairYjsDocument(PROJECT, docId);
    expect(report.skippedUpdates).toHaveLength(0);
    expect(report.recovered).toBe(true);
  });
});
