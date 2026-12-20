/**
 * backend/tests/storageService.test.js
 *
 * Issue #2363 — presigned upload session lifecycle and orphan garbage
 * collection. Covers: an abandoned session getting garbage-collected after
 * the threshold, a checksum-mismatched completion being rejected (and the
 * object deleted) rather than registered as valid, and the nightly
 * reconciliation job correctly flagging an orphan object.
 */

import { jest } from '@jest/globals';

let mockDb = null;
const mockS3Send = jest.fn();

jest.mock('@aws-sdk/client-s3', () => {
  class FakeS3Client {
    send(...args) {
      return mockS3Send(...args);
    }
  }
  class FakeCommand {
    constructor(input) {
      this.input = input;
    }
  }
  return {
    S3Client: FakeS3Client,
    PutObjectCommand: FakeCommand,
    GetObjectCommand: FakeCommand,
    DeleteObjectCommand: class extends FakeCommand {},
    HeadObjectCommand: FakeCommand,
    ListObjectsV2Command: class extends FakeCommand {},
    CreateMultipartUploadCommand: class extends FakeCommand {},
    UploadPartCommand: class extends FakeCommand {},
    CompleteMultipartUploadCommand: class extends FakeCommand {},
    AbortMultipartUploadCommand: class extends FakeCommand {},
  };
});

jest.mock('@aws-sdk/lib-storage', () => ({ Upload: jest.fn() }));
jest.mock(
  '@aws-sdk/s3-request-presigner',
  () => ({ getSignedUrl: jest.fn(async () => 'https://example-presigned-url.test/part') }),
  { virtual: true }
);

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
    if (!mockDb) throw new Error('Database not initialized.');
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
  createUploadSession,
  completeUploadSession,
  abortStaleUploadSessions,
  reconcileStorageInventory,
  purgeQuarantinedOrphans,
  getStorageLifecycleMetrics,
} = require('../src/services/storageService.js');

describe('storageService — presigned upload session lifecycle (#2363)', () => {
  beforeAll(async () => {
    await initializeDatabase();
  });

  afterAll(async () => {
    await closeDatabase();
  });

  beforeEach(() => {
    mockS3Send.mockReset();
  });

  test('createUploadSession opens a multipart upload and records an initiated session row', async () => {
    mockS3Send.mockResolvedValueOnce({ UploadId: 'upload-123' });

    const session = await createUploadSession({
      key: 'artifacts/testnet/abc/wasm/contract.wasm',
      expectedSha256Base64: 'EXPECTEDHASH==',
    });

    expect(session.uploadId).toBe('upload-123');
    expect(mockS3Send).toHaveBeenCalledTimes(1);

    const db = mockDb;
    const row = await db.get(
      'SELECT status, expected_sha256_base64 FROM storage_upload_sessions WHERE id = ?',
      [session.sessionId]
    );
    expect(row.status).toBe('initiated');
    expect(row.expected_sha256_base64).toBe('EXPECTEDHASH==');
  });

  test('completeUploadSession rejects and deletes the object when the checksum does not match', async () => {
    mockS3Send.mockResolvedValueOnce({ UploadId: 'upload-456' });
    const session = await createUploadSession({
      key: 'artifacts/testnet/def/wasm/contract.wasm',
      expectedSha256Base64: 'EXPECTEDHASH==',
    });

    // CompleteMultipartUploadCommand resolves with a different checksum
    // than the session expects, then the delete call.
    mockS3Send.mockResolvedValueOnce({ ChecksumSHA256: 'WRONGHASH==' });
    mockS3Send.mockResolvedValueOnce({});

    await expect(
      completeUploadSession({
        sessionId: session.sessionId,
        uploadId: session.uploadId,
        key: session.key,
        parts: [{ ETag: '"abc"', PartNumber: 1 }],
      })
    ).rejects.toThrow(/checksum/i);

    // Complete + Delete = 2 additional sends beyond the initial create.
    expect(mockS3Send).toHaveBeenCalledTimes(3);

    const row = await mockDb.get(
      'SELECT status, actual_sha256_base64 FROM storage_upload_sessions WHERE id = ?',
      [session.sessionId]
    );
    expect(row.status).toBe('checksum_rejected');
    expect(row.actual_sha256_base64).toBe('WRONGHASH==');
  });

  test('completeUploadSession registers the session as completed when the checksum matches', async () => {
    mockS3Send.mockResolvedValueOnce({ UploadId: 'upload-789' });
    const session = await createUploadSession({
      key: 'artifacts/testnet/ghi/wasm/contract.wasm',
      expectedSha256Base64: 'MATCHINGHASH==',
    });

    mockS3Send.mockResolvedValueOnce({ ChecksumSHA256: 'MATCHINGHASH==' });

    const result = await completeUploadSession({
      sessionId: session.sessionId,
      uploadId: session.uploadId,
      key: session.key,
      parts: [{ ETag: '"abc"', PartNumber: 1 }],
    });
    expect(result.checksum).toBe('MATCHINGHASH==');

    const row = await mockDb.get(
      'SELECT status FROM storage_upload_sessions WHERE id = ?',
      [session.sessionId]
    );
    expect(row.status).toBe('completed');
  });

  test('abortStaleUploadSessions garbage-collects a session abandoned past the threshold, but leaves a fresh one alone', async () => {
    mockS3Send.mockResolvedValueOnce({ UploadId: 'upload-stale' });
    const staleSession = await createUploadSession({
      key: 'artifacts/testnet/stale/wasm/contract.wasm',
    });
    await mockDb.run(
      `UPDATE storage_upload_sessions SET created_at = datetime('now', '-2 days') WHERE id = ?`,
      [staleSession.sessionId]
    );

    mockS3Send.mockResolvedValueOnce({ UploadId: 'upload-fresh' });
    const freshSession = await createUploadSession({
      key: 'artifacts/testnet/fresh/wasm/contract.wasm',
    });

    mockS3Send.mockResolvedValueOnce({}); // AbortMultipartUploadCommand for the stale one

    const aborted = await abortStaleUploadSessions({
      olderThanMs: 1000 * 60 * 60 * 24,
    });
    expect(aborted).toHaveLength(1);
    expect(aborted[0].id).toBe(staleSession.sessionId);

    const staleRow = await mockDb.get(
      'SELECT status FROM storage_upload_sessions WHERE id = ?',
      [staleSession.sessionId]
    );
    const freshRow = await mockDb.get(
      'SELECT status FROM storage_upload_sessions WHERE id = ?',
      [freshSession.sessionId]
    );
    expect(staleRow.status).toBe('aborted');
    expect(freshRow.status).toBe('initiated');
  });

  test('reconcileStorageInventory quarantines a bucket object with no matching completed session, then purgeQuarantinedOrphans removes it once its grace period elapses', async () => {
    const fakeClient = { send: jest.fn() };
    fakeClient.send.mockResolvedValueOnce({
      Contents: [{ Key: 'artifacts/testnet/phantom/wasm/contract.wasm', Size: 4096 }],
    });

    const orphans = await reconcileStorageInventory({ client: fakeClient });
    expect(orphans).toHaveLength(1);
    expect(orphans[0].bytes).toBe(4096);

    const metrics = await getStorageLifecycleMetrics();
    expect(metrics.orphanBytes).toBe(4096);

    const row = await mockDb.get(
      `SELECT status FROM storage_upload_sessions WHERE object_key = ?`,
      ['artifacts/testnet/phantom/wasm/contract.wasm']
    );
    expect(row.status).toBe('quarantined');

    // Grace period hasn't elapsed yet — nothing purged.
    const tooEarly = await purgeQuarantinedOrphans({ client: fakeClient });
    expect(tooEarly).toHaveLength(0);

    await mockDb.run(
      `UPDATE storage_upload_sessions SET quarantined_at = datetime('now', '-8 days') WHERE object_key = ?`,
      ['artifacts/testnet/phantom/wasm/contract.wasm']
    );
    fakeClient.send.mockResolvedValueOnce({}); // DeleteObjectCommand

    const purged = await purgeQuarantinedOrphans({ client: fakeClient });
    expect(purged).toHaveLength(1);

    const finalRow = await mockDb.get(
      `SELECT status FROM storage_upload_sessions WHERE object_key = ?`,
      ['artifacts/testnet/phantom/wasm/contract.wasm']
    );
    expect(finalRow.status).toBe('purged');
  });
});
