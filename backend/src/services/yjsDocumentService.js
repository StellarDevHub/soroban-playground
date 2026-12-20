// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT

import * as Y from 'yjs';
import crypto from 'crypto';
import { getDatabase } from '../database/connection.js';

// Size-triggered compaction threshold: once a document's update log exceeds
// this many rows, prune everything behind a retained tail. The merged
// `snapshot` row is already rewritten on every applyYjsUpdate call, so the
// update log's only remaining purpose is letting an already-connected
// client catch up incrementally via getYjsUpdatesSince; nothing is lost by
// truncating the part no in-progress sync still needs.
const COMPACTION_THRESHOLD = 500;
const COMPACTION_RETAIN_COUNT = 200;

function computeUpdateChecksum(base64Update) {
  return crypto.createHash('sha256').update(base64Update).digest('hex');
}

function normalizeId(value, name) {
  if (typeof value !== 'string' || !value.trim()) {
    throw new Error(`${name} is required`);
  }
  return value.trim().slice(0, 256);
}

function decodeBase64(value, name) {
  if (typeof value !== 'string' || value.length === 0) {
    throw new Error(`${name} must be a base64 string`);
  }
  try {
    return Uint8Array.from(Buffer.from(value, 'base64'));
  } catch {
    throw new Error(`${name} is not valid base64`);
  }
}

function encodeBase64(value) {
  return Buffer.from(value).toString('base64');
}

function toUint8Array(value) {
  if (!value) return null;
  if (value instanceof Uint8Array) return value;
  if (ArrayBuffer.isView(value))
    return new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
  if (Buffer.isBuffer(value)) return Uint8Array.from(value);
  if (typeof value === 'string') {
    return Uint8Array.from(Buffer.from(value, 'base64'));
  }
  return null;
}

const inMemoryDocs = new Map();

function roomDoc(projectId, documentId) {
  const key = `${projectId}:${documentId}`;
  if (!inMemoryDocs.has(key)) inMemoryDocs.set(key, new Y.Doc());
  return inMemoryDocs.get(key);
}

export async function loadYjsDocument(projectId, documentId) {
  const project = normalizeId(projectId, 'projectId');
  const docId = normalizeId(documentId, 'documentId');
  const db = getDatabase();
  const row = await db.get(
    'SELECT snapshot FROM yjs_documents WHERE project_id = ? AND document_id = ?',
    [project, docId]
  );
  const doc = roomDoc(project, docId);
  if (row?.snapshot) {
    const snapshot = toUint8Array(row.snapshot);
    if (snapshot?.length) Y.applyUpdate(doc, snapshot);
  }
  return doc;
}

export async function applyYjsUpdate(projectId, documentId, updateValue) {
  const project = normalizeId(projectId, 'projectId');
  const docId = normalizeId(documentId, 'documentId');
  const update =
    typeof updateValue === 'string'
      ? decodeBase64(updateValue, 'update')
      : toUint8Array(updateValue);
  if (!update?.length) throw new Error('update must contain Yjs binary data');

  const db = getDatabase();
  const doc = await loadYjsDocument(project, docId);
  Y.applyUpdate(doc, update);

  const fullState = Y.encodeStateAsUpdate(doc);
  const stateVector = Y.encodeStateVector(doc);
  await db.run(
    `INSERT INTO yjs_documents (project_id, document_id, snapshot, state_vector, updated_at)
     VALUES (?, ?, ?, ?, CURRENT_TIMESTAMP)
     ON CONFLICT(project_id, document_id) DO UPDATE SET
       snapshot = excluded.snapshot,
       state_vector = excluded.state_vector,
       updated_at = CURRENT_TIMESTAMP`,
    [project, docId, encodeBase64(fullState), encodeBase64(stateVector)]
  );
  const encodedUpdate = encodeBase64(update);
  await db.run(
    `INSERT INTO yjs_document_updates (project_id, document_id, update_data, state_vector, checksum)
     VALUES (?, ?, ?, ?, ?)`,
    [
      project,
      docId,
      encodedUpdate,
      encodeBase64(stateVector),
      computeUpdateChecksum(encodedUpdate),
    ]
  );

  await compactYjsDocumentUpdatesIfNeeded(project, docId);

  return {
    projectId: project,
    documentId: docId,
    update: encodedUpdate,
    snapshot: encodeBase64(fullState),
    stateVector: encodeBase64(stateVector),
  };
}

/**
 * Prunes a document's update log once it grows past COMPACTION_THRESHOLD
 * rows, keeping only the most recent COMPACTION_RETAIN_COUNT. Safe because
 * `yjs_documents.snapshot` is already the fully merged state as of every
 * write; the update log's only job is incremental catch-up for a client
 * that is already mid-sync, which `getYjsUpdatesSince` guards below by
 * detecting when a caller's requested range fell behind the compaction
 * watermark and telling it to resync from the snapshot instead of silently
 * returning an incomplete update list.
 */
export async function compactYjsDocumentUpdatesIfNeeded(projectId, documentId) {
  const db = getDatabase();
  const countRow = await db.get(
    'SELECT COUNT(*) AS count, MAX(id) AS maxId FROM yjs_document_updates WHERE project_id = ? AND document_id = ?',
    [projectId, documentId]
  );
  const count = Number(countRow?.count || 0);
  if (count <= COMPACTION_THRESHOLD) return null;

  const cutoffRow = await db.get(
    `SELECT id FROM yjs_document_updates
     WHERE project_id = ? AND document_id = ?
     ORDER BY id DESC LIMIT 1 OFFSET ?`,
    [projectId, documentId, COMPACTION_RETAIN_COUNT - 1]
  );
  if (!cutoffRow) return null;

  await db.run(
    'DELETE FROM yjs_document_updates WHERE project_id = ? AND document_id = ? AND id < ?',
    [projectId, documentId, cutoffRow.id]
  );
  await db.run(
    `UPDATE yjs_documents SET compacted_through_id = ?
     WHERE project_id = ? AND document_id = ? AND compacted_through_id < ?`,
    [cutoffRow.id, projectId, documentId, cutoffRow.id]
  );

  return { compactedThroughId: cutoffRow.id, retained: COMPACTION_RETAIN_COUNT };
}

/**
 * Background scheduler sweeping every known document for compaction, for
 * deployments where writes are too infrequent to naturally trigger the
 * opportunistic check inside applyYjsUpdate. Mirrors AuditService's
 * startHourlyAnchorScheduler setInterval/unref/{stop,tick} shape.
 */
export function startYjsCompactionScheduler({ intervalMs = 60 * 60 * 1000 } = {}) {
  const tick = async () => {
    const db = getDatabase();
    const docs = await db.all(
      'SELECT project_id, document_id FROM yjs_documents'
    );
    const results = [];
    for (const doc of docs) {
      try {
        const result = await compactYjsDocumentUpdatesIfNeeded(
          doc.project_id,
          doc.document_id
        );
        if (result) results.push({ ...doc, ...result });
      } catch {
        // One document's compaction failure must not block the sweep for
        // the rest; corruption/repair is handled separately by
        // verifyAndRepairYjsDocument.
      }
    }
    return results;
  };

  const timer = setInterval(tick, intervalMs);
  timer.unref?.();
  return { stop: () => clearInterval(timer), tick };
}

/**
 * Rebuilds a document's state by replaying its surviving update log from
 * scratch, verifying each row's checksum first. A row that fails the check
 * is skipped (not applied, not thrown on) and recorded in the returned
 * repair report instead of aborting reconstruction for every collaborator.
 * Pass `persist: true` to overwrite the stored snapshot with the recovered
 * state once you've reviewed the report.
 */
export async function verifyAndRepairYjsDocument(
  projectId,
  documentId,
  { persist = false } = {}
) {
  const project = normalizeId(projectId, 'projectId');
  const docId = normalizeId(documentId, 'documentId');
  const db = getDatabase();

  const rows = await db.all(
    'SELECT id, update_data, checksum FROM yjs_document_updates WHERE project_id = ? AND document_id = ? ORDER BY id ASC',
    [project, docId]
  );

  const doc = new Y.Doc();
  const skipped = [];
  let appliedCount = 0;

  for (const row of rows) {
    const encodedUpdate =
      typeof row.update_data === 'string'
        ? row.update_data
        : encodeBase64(toUint8Array(row.update_data) ?? new Uint8Array());

    if (row.checksum && computeUpdateChecksum(encodedUpdate) !== row.checksum) {
      skipped.push({ id: row.id, reason: 'checksum_mismatch' });
      continue;
    }

    try {
      const update = toUint8Array(encodedUpdate);
      if (!update?.length) {
        skipped.push({ id: row.id, reason: 'empty_or_undecodable' });
        continue;
      }
      Y.applyUpdate(doc, update);
      appliedCount += 1;
    } catch (err) {
      skipped.push({ id: row.id, reason: `apply_failed: ${err.message}` });
    }
  }

  const recoveredSnapshot = Y.encodeStateAsUpdate(doc);
  const recoveredStateVector = Y.encodeStateVector(doc);

  if (persist) {
    await db.run(
      `INSERT INTO yjs_documents (project_id, document_id, snapshot, state_vector, updated_at)
       VALUES (?, ?, ?, ?, CURRENT_TIMESTAMP)
       ON CONFLICT(project_id, document_id) DO UPDATE SET
         snapshot = excluded.snapshot,
         state_vector = excluded.state_vector,
         updated_at = CURRENT_TIMESTAMP`,
      [
        project,
        docId,
        encodeBase64(recoveredSnapshot),
        encodeBase64(recoveredStateVector),
      ]
    );
    inMemoryDocs.set(`${project}:${docId}`, doc);
  }

  return {
    projectId: project,
    documentId: docId,
    totalUpdates: rows.length,
    appliedCount,
    skippedUpdates: skipped,
    recovered: skipped.length === 0 && rows.length > 0,
    recoveredSnapshot: encodeBase64(recoveredSnapshot),
    persisted: Boolean(persist),
  };
}

export async function getYjsDocumentState(projectId, documentId) {
  const project = normalizeId(projectId, 'projectId');
  const docId = normalizeId(documentId, 'documentId');
  const db = getDatabase();
  const row = await db.get(
    'SELECT snapshot, state_vector, updated_at FROM yjs_documents WHERE project_id = ? AND document_id = ?',
    [project, docId]
  );
  if (!row) {
    const doc = roomDoc(project, docId);
    return {
      projectId: project,
      documentId: docId,
      snapshot: encodeBase64(Y.encodeStateAsUpdate(doc)),
      stateVector: encodeBase64(Y.encodeStateVector(doc)),
      updatedAt: null,
    };
  }
  return {
    projectId: project,
    documentId: docId,
    snapshot:
      typeof row.snapshot === 'string'
        ? row.snapshot
        : encodeBase64(toUint8Array(row.snapshot) ?? new Uint8Array()),
    stateVector:
      typeof row.state_vector === 'string'
        ? row.state_vector
        : encodeBase64(toUint8Array(row.state_vector) ?? new Uint8Array()),
    updatedAt: row.updated_at,
  };
}

export async function getYjsUpdatesSince(projectId, documentId, sinceId = 0) {
  const project = normalizeId(projectId, 'projectId');
  const docId = normalizeId(documentId, 'documentId');
  const normalizedSinceId = Number(sinceId) || 0;
  const db = getDatabase();

  const docRow = await db.get(
    'SELECT compacted_through_id FROM yjs_documents WHERE project_id = ? AND document_id = ?',
    [project, docId]
  );
  const compactedThroughId = Number(docRow?.compacted_through_id || 0);
  if (compactedThroughId > normalizedSinceId) {
    // The caller's requested range was pruned by compaction. Returning the
    // post-compaction rows alone would silently hand back an incomplete
    // update list that can't reconstruct the true document state — tell
    // the caller to resync from the merged snapshot instead.
    return {
      resyncRequired: true,
      compactedThroughId,
      updates: [],
    };
  }

  const rows = await db.all(
    'SELECT id, update_data, state_vector, created_at FROM yjs_document_updates WHERE project_id = ? AND document_id = ? AND id > ? ORDER BY id ASC',
    [project, docId, normalizedSinceId]
  );
  return {
    resyncRequired: false,
    compactedThroughId,
    updates: rows.map((row) => ({
      id: row.id,
      update:
        typeof row.update_data === 'string'
          ? row.update_data
          : encodeBase64(toUint8Array(row.update_data) ?? new Uint8Array()),
      stateVector:
        typeof row.state_vector === 'string'
          ? row.state_vector
          : encodeBase64(toUint8Array(row.state_vector) ?? new Uint8Array()),
      createdAt: row.created_at,
    })),
  };
}
