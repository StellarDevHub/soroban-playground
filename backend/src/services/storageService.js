// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT

// Production: Compiler Artifact S3 / Cloudflare R2 Persistent Storage Adapter
// Uploads compiled WASM binaries and build logs to S3-compatible object storage

// Unified Patent Registry & Licensing Marketplace Suite
// Extended to support IPFS-backed patent document previewers, licensing payment
// escrow evidence bundles, and dispute dashboard artifacts.

import {
  S3Client,
  PutObjectCommand,
  GetObjectCommand,
  DeleteObjectCommand,
  HeadObjectCommand,
  ListObjectsV2Command,
  CreateMultipartUploadCommand,
  UploadPartCommand,
  CompleteMultipartUploadCommand,
  AbortMultipartUploadCommand,
} from '@aws-sdk/client-s3';
import { Upload } from '@aws-sdk/lib-storage';
import { getSignedUrl } from '@aws-sdk/s3-request-presigner';
import { Readable, Transform } from 'stream';
import path from 'path';
import { fileURLToPath } from 'url';
import crypto from 'crypto';
import client from 'prom-client';
import { getDatabase } from '../database/connection.js';

const __dirname = path.dirname(fileURLToPath(import.meta.url));

/**
 * Storage configuration from environment variables
 */
const STORAGE_CONFIG = {
  endpoint: process.env.S3_ENDPOINT || process.env.R2_ENDPOINT,
  region: process.env.S3_REGION || 'us-east-1',
  accessKeyId: process.env.S3_ACCESS_KEY_ID || process.env.R2_ACCESS_KEY_ID,
  secretAccessKey:
    process.env.S3_SECRET_ACCESS_KEY || process.env.R2_SECRET_ACCESS_KEY,
  bucket:
    process.env.S3_BUCKET || process.env.R2_BUCKET || 'soroban-playground',
  forcePathStyle: process.env.S3_FORCE_PATH_STYLE === 'true',
  signatureVersion: process.env.S3_SIGNATURE_VERSION || 'v4',
};

// Initialize S3 client
const s3Client = new S3Client({
  endpoint: STORAGE_CONFIG.endpoint,
  region: STORAGE_CONFIG.region,
  credentials: {
    accessKeyId: STORAGE_CONFIG.accessKeyId,
    secretAccessKey: STORAGE_CONFIG.secretAccessKey,
  },
  forcePathStyle: STORAGE_CONFIG.forcePathStyle,
});

/**
 * Artifact types for storage organization
 */
export const ARTIFACT_TYPE = {
  WASM_BINARY: 'wasm',
  BUILD_LOG: 'log',
  SOURCE_MAP: 'sourcemap',
  COMPILE_METADATA: 'metadata',
  CONTRACT_ARTIFACT: 'artifact',
  PATENT_DOCUMENT: 'patent-doc',
  LICENSING_ESCROW: 'licensing-escrow',
  DISPUTE_EVIDENCE: 'dispute-evidence',
  IPFS_MANIFEST: 'ipfs-manifest',
};

/**
 * Network identifiers
 */
export const NETWORK = {
  FUTURENET: 'futurenet',
  TESTNET: 'testnet',
  MAINNET: 'mainnet',
  LOCAL: 'local',
};

/**
 * Patent registry storage namespaces
 */
export const PATENT_STORAGE_NAMESPACE = {
  PATENTS: 'patents',
  LICENSING: 'licensing',
  DISPUTIES: 'disputes',
};

/**
 * Generate storage key for artifact
 * @param {string} contractId - Contract ID
 * @param {string} network - Network identifier
 * @param {string} artifactType - Type of artifact
 * @param {string} filename - Original filename
 * @returns {string} Storage key (path)
 */
export function generateStorageKey(
  contractId,
  network,
  artifactType,
  filename
) {
  const timestamp = Date.now();
  const ext = path.extname(filename);
  const baseName = path.basename(filename, ext);
  const sanitized = baseName.replace(/[^a-zA-Z0-9-_]/g, '_');
  return `artifacts/${network}/${contractId}/${artifactType}/${timestamp}_${sanitized}${ext}`;
}

/**
 * Generate a storage key for a patent registry object.
 * @param {string} namespace - One of PATENT_STORAGE_NAMESPACE
 * @param {string} entityId - Patent, license, or dispute ID
 * @param {string} artifactType - Artifact type
 * @param {string} filename - Original filename
 * @returns {string} Storage key
 */
export function generatePatentStorageKey(
  namespace,
  entityId,
  artifactType,
  filename
) {
  if (!Object.values(PATENT_STORAGE_NAMESPACE).includes(namespace)) {
    throw new Error(`Invalid patent storage namespace: ${namespace}`);
  }
  const timestamp = Date.now();
  const ext = path.extname(filename);
  const baseName = path.basename(filename, ext);
  const sanitized = baseName.replace(/[^a-zA-Z0-9-_]/g, '_');
  return `${namespace}/${entityId}/${artifactType}/${timestamp}_${sanitized}${ext}`;
}

/**
 * Generate hash of file content for integrity verification
 * @param {Buffer|string} content - File content
 * @returns {string} SHA-256 hash
 */
export function computeContentHash(content) {
  const hash = crypto.createHash('sha256');
  hash.update(typeof content === 'string' ? Buffer.from(content) : content);
  return hash.digest('hex');
}

/**
 * Compute a deterministic IPFS-compatible content identifier (CID) for a buffer.
 * This mirrors the multibase base32 'b' multihash format used by IPFS.
 * @param {Buffer|string} content - File content
 * @returns {string} CID string (sha256 multihash)
 */
export function computeContentIdentifier(content) {
  const buffer = typeof content === 'string' ? Buffer.from(content) : content;
  // multihash: 0x12 (sha256) + 0x20 (32 bytes) + digest
  const digest = crypto.createHash('sha256').update(buffer).digest();
  const multiHash = Buffer.concat([Buffer.from([0x12, 0x20]), digest]);
  return `b${encodeBase32(multiHash)}`;
}

/**
 * Encode a buffer as lowercase base32 without padding (RFC4648 alphabet).
 * @param {Buffer} buffer
 * @returns {string}
 */
function encodeBase32(buffer) {
  const alphabet = 'abcdefghijklmnopqrstuvwxyz234567';
  let bits = 0;
  let value = 0;
  let output = '';
  for (const byte of buffer) {
    value = (value << 8) | byte;
    bits += 8;
    while (bits >= 5) {
      bits -= 5;
      output += alphabet[(value >>> bits) & 0x1f];
    }
  }
  if (bits > 0) {
    output += alphabet[(value << (5 - bits)) & 0x1f];
  }
  return output;
}

/**
 * Upload buffer to S3/R2
 * @param {Buffer} buffer - File content
 * @param {string} key - Storage key
 * @param {object} metadata - Optional metadata
 * @returns {Promise<object>} Upload result
 */
async function uploadBuffer(buffer, key, metadata = {}) {
  const contentHash = computeContentHash(buffer);
  const params = {
    Bucket: STORAGE_CONFIG.bucket,
    Key: key,
    Body: buffer,
    ContentType: getContentType(key),
    Metadata: {
      ...metadata,
      contentHash,
      uploadedAt: new Date().toISOString(),
    },
  };

  // Use multipart upload for large files (> 5MB)
  if (buffer.length > 5 * 1024 * 1024) {
    const upload = new Upload({
      client: s3Client,
      params,
      queueSize: 4,
      partSize: 10 * 1024 * 1024,
      leavePartsOnError: false,
    });

    return upload.done();
  }

  const command = new PutObjectCommand(params);
  return s3Client.send(command);
}

/** Maximum size of a streamed upload (25 MB). */
export const MAX_UPLOAD_BYTES = 25 * 1024 * 1024;

/** Default multipart part size while streaming to S3/R2. */
export const STREAM_PART_SIZE = 8 * 1024 * 1024;

/** Raised when a streaming upload crosses the configured byte limit. */
export class UploadSizeLimitError extends Error {
  constructor(maxBytes = MAX_UPLOAD_BYTES) {
    super(
      `Upload exceeds the ${Math.round(maxBytes / (1024 * 1024))}MB maximum size limit (${maxBytes} bytes)`
    );
    this.name = 'UploadSizeLimitError';
    this.code = 'UPLOAD_SIZE_LIMIT_EXCEEDED';
    this.statusCode = 413;
    this.maxBytes = maxBytes;
  }
}

/** Raised when the completed upload's checksum does not match its ETag. */
export class UploadChecksumError extends Error {
  constructor(
    message = 'Uploaded object checksum does not match the expected checksum/ETag'
  ) {
    super(message);
    this.name = 'UploadChecksumError';
    this.code = 'CHECKSUM_MISMATCH';
    this.statusCode = 400;
  }
}

function normalizeExpectedChecksum(expectedChecksum) {
  return String(expectedChecksum)
    .trim()
    .replace(/^sha256:/i, '')
    .replace(/^md5:/i, '')
    .replace(/^"|"$/g, '')
    .toLowerCase();
}

function matchesExpectedChecksum(
  expectedChecksum,
  md5Hex,
  sha256Hex,
  sha256Base64
) {
  const expected = normalizeExpectedChecksum(expectedChecksum);
  return (
    expected === md5Hex.toLowerCase() ||
    expected === sha256Hex.toLowerCase() ||
    expected === sha256Base64.toLowerCase()
  );
}

async function deleteUploadedObject(client, bucket, key) {
  try {
    await client.send(new DeleteObjectCommand({ Bucket: bucket, Key: key }));
  } catch {
    // Best effort: surface the checksum failure even if cleanup fails.
  }
}

/**
 * Stream an upload directly to S3/R2 through `@aws-sdk/lib-storage`'s
 * `Upload` without ever buffering the full object in memory.
 *
 * While bytes flow through, the helper counts them against `maxBytes`
 * (25 MB by default), computes MD5/SHA-256, and tracks multipart ETags at
 * the configured `partSize` boundaries. After completion the object's ETag
 * is validated; on mismatch the object is deleted and an
 * `UploadChecksumError` is thrown. Exceeding the byte cap aborts the upload
 * and throws `UploadSizeLimitError`.
 *
 * @param {Readable|AsyncIterable|Buffer|string} input - Source stream
 * @param {string} key - Storage key
 * @param {object} metadata - Optional object metadata
 * @param {object} options - Optional overrides (client, bucket, maxBytes, partSize, expectedChecksum, contentType)
 * @returns {Promise<object>} Upload result with checksums and verification status
 */
export async function uploadStream(input, key, metadata = {}, options = {}) {
  if (!key) throw new Error('A storage key is required for streaming uploads');

  const client = options.client || s3Client;
  const bucket = options.bucket || STORAGE_CONFIG.bucket;
  const maxBytes =
    Number.isFinite(options.maxBytes) && options.maxBytes > 0
      ? options.maxBytes
      : MAX_UPLOAD_BYTES;
  const partSize =
    Number.isFinite(options.partSize) && options.partSize > 0
      ? options.partSize
      : STREAM_PART_SIZE;
  const expectedChecksum =
    options.expectedChecksum ??
    options.checksum ??
    metadata.expectedChecksum ??
    metadata.checksum ??
    null;

  let source;
  if (
    typeof input === 'string' ||
    Buffer.isBuffer(input) ||
    input instanceof Uint8Array
  ) {
    source = Readable.from([
      Buffer.isBuffer(input) ? input : Buffer.from(input),
    ]);
  } else if (input instanceof Readable) {
    source = input;
  } else if (input && typeof input[Symbol.asyncIterator] === 'function') {
    source = Readable.from(input);
  } else {
    throw new TypeError(
      'uploadStream requires a readable stream, async iterable, Buffer, or string'
    );
  }

  const md5 = crypto.createHash('md5');
  const sha256 = crypto.createHash('sha256');
  let currentPart = crypto.createHash('md5');
  let currentPartBytes = 0;
  const partDigests = [];
  let totalBytes = 0;
  let limitError = null;
  let checksumVerified = false;

  const meter = new Transform({
    transform(chunk, encoding, callback) {
      const buffer = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
      totalBytes += buffer.length;
      if (totalBytes > maxBytes) {
        limitError = new UploadSizeLimitError(maxBytes);
        if (typeof source.destroy === 'function') source.destroy();
        callback(limitError);
        return;
      }

      md5.update(buffer);
      sha256.update(buffer);

      let offset = 0;
      while (offset < buffer.length) {
        const remaining = partSize - currentPartBytes;
        const end = Math.min(offset + remaining, buffer.length);
        currentPart.update(buffer.subarray(offset, end));
        currentPartBytes += end - offset;
        offset = end;
        if (currentPartBytes === partSize) {
          partDigests.push(currentPart.digest());
          currentPart = crypto.createHash('md5');
          currentPartBytes = 0;
        }
      }

      callback(null, buffer);
    },
  });

  source.on('error', (error) => {
    if (!meter.destroyed) meter.destroy(error);
  });
  source.pipe(meter);

  const params = {
    Bucket: bucket,
    Key: key,
    Body: meter,
    ContentType:
      options.contentType || metadata.contentType || getContentType(key),
    Metadata: {
      ...metadata,
      uploadedAt: metadata.uploadedAt || new Date().toISOString(),
    },
  };

  const upload = new Upload({
    client,
    params,
    queueSize: options.queueSize || 4,
    partSize,
    leavePartsOnError: false,
  });

  let result;
  try {
    result = await upload.done();
  } catch (error) {
    if (typeof source.destroy === 'function' && !source.destroyed)
      source.destroy();
    if (typeof meter.destroy === 'function' && !meter.destroyed)
      meter.destroy();
    if (limitError) {
      try {
        if (typeof upload.abort === 'function') await upload.abort();
      } catch {
        // Ignore abort errors; the limit failure is the actionable error.
      }
      throw limitError;
    }
    throw error;
  }

  if (limitError) {
    try {
      if (typeof upload.abort === 'function') await upload.abort();
    } catch {
      // Ignore abort errors; the limit failure is the actionable error.
    }
    await deleteUploadedObject(client, bucket, key);
    throw limitError;
  }

  const md5Hex = md5.digest('hex');
  const sha256Buffer = sha256.digest();
  const sha256Hex = sha256Buffer.toString('hex');
  const sha256Base64 = sha256Buffer.toString('base64');

  // Finish the multipart ETag calculation. S3/R2's multipart ETag is
  // MD5(concat(part MD5 digests)) + "-" + part count.
  const finalizedParts = [...partDigests];
  if (currentPartBytes > 0 || finalizedParts.length === 0) {
    finalizedParts.push(currentPart.digest());
  }
  const multipartHash = crypto.createHash('md5');
  for (const digest of finalizedParts) multipartHash.update(digest);
  const multipartEtag = `${multipartHash.digest('hex')}-${finalizedParts.length}`;

  const etag = result?.ETag ? String(result.ETag).replace(/^"|"$/g, '') : '';
  let etagValid = false;

  if (etag) {
    if (/^[a-f0-9]{32}$/i.test(etag)) {
      if (etag.toLowerCase() !== md5Hex) {
        await deleteUploadedObject(client, bucket, key);
        throw new UploadChecksumError(
          `Uploaded object MD5 checksum (${md5Hex}) does not match ETag (${etag})`
        );
      }
      etagValid = true;
    } else if (/^[a-f0-9]{32}-\d+$/i.test(etag)) {
      if (etag.toLowerCase() !== multipartEtag) {
        await deleteUploadedObject(client, bucket, key);
        throw new UploadChecksumError(
          `Uploaded object multipart checksum (${multipartEtag}) does not match ETag (${etag})`
        );
      }
      etagValid = true;
    } else if (!expectedChecksum) {
      await deleteUploadedObject(client, bucket, key);
      throw new UploadChecksumError(
        `Unrecognized ETag format for checksum validation: ${etag}`
      );
    }
  }

  if (expectedChecksum) {
    if (
      !matchesExpectedChecksum(
        expectedChecksum,
        md5Hex,
        sha256Hex,
        sha256Base64
      )
    ) {
      await deleteUploadedObject(client, bucket, key);
      throw new UploadChecksumError(
        'Uploaded object checksum does not match the expected checksum'
      );
    }
    etagValid = true;
  }

  checksumVerified = etagValid;

  return {
    ...result,
    key,
    bucket,
    size: totalBytes,
    contentHash: sha256Hex,
    md5: md5Hex,
    sha256: sha256Hex,
    sha256Base64,
    etag,
    checksumVerified,
  };
}

/**
 * Get content type from file extension
 * @param {string} filename
 * @returns {string} MIME type
 */
function getContentType(filename) {
  const ext = path.extname(filename).toLowerCase();
  const types = {
    '.wasm': 'application/wasm',
    '.txt': 'text/plain',
    '.json': 'application/json',
    '.log': 'text/plain',
    '.map': 'application/json',
    '.md': 'text/markdown',
    '.tar.gz': 'application/gzip',
    '.pdf': 'application/pdf',
    '.png': 'image/png',
    '.jpeg': 'image/jpeg',
    '.jpg': 'image/jpeg',
    '.svg': 'image/svg+xml',
  };
  return types[ext] || 'application/octet-stream';
}

/**
 * Convert stream to buffer
 * @param {Readable} stream
 * @returns {Promise<Buffer>}
 */
async function streamToBuffer(stream) {
  const chunks = [];
  for await (const chunk of stream) {
    chunks.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk));
  }
  return Buffer.concat(chunks);
}

// --- Presigned upload session lifecycle (#2363) ---------------------------
//
// Abort an in-progress multipart upload after this long with no completion
// call, and quarantine (rather than immediately delete) a bucket object
// that has no matching completed session for this long before actually
// purging it.
const ABANDONED_SESSION_THRESHOLD_MS = 1000 * 60 * 60 * 24; // 24 hours
const ORPHAN_QUARANTINE_GRACE_MS = 1000 * 60 * 60 * 24 * 7; // 7 days

export const storageMetricsRegistry = new client.Registry();

export const storageOrphanBytesGauge = new client.Gauge({
  name: 'storage_orphan_bytes',
  help: 'Bytes currently quarantined as orphaned storage objects',
});
storageMetricsRegistry.registerMetric(storageOrphanBytesGauge);

export const storageSessionAbandonmentRate = new client.Gauge({
  name: 'storage_session_abandonment_rate',
  help: 'Fraction of resolved upload sessions (aborted or checksum-rejected) over the last reconciliation window',
});
storageMetricsRegistry.registerMetric(storageSessionAbandonmentRate);

/**
 * Begins a presigned multipart upload session. The caller (an authenticated
 * API route, not this function) is responsible for deciding who may upload
 * to `key`; this only tracks the session and issues the S3-native
 * multipart upload id that per-part presigned URLs are built against.
 *
 * `expectedSha256Base64` binds the session to the hash the final assembled
 * object must match (base64, matching S3's own `ChecksumSHA256` response
 * shape) so a completed-but-wrong-content upload is rejected at
 * registration instead of being stored as valid.
 */
export async function createUploadSession({
  key,
  bucket = STORAGE_CONFIG.bucket,
  expectedSha256Base64 = null,
  contentType,
}) {
  const command = new CreateMultipartUploadCommand({
    Bucket: bucket,
    Key: key,
    ContentType: contentType,
    ChecksumAlgorithm: 'SHA256',
  });
  const { UploadId } = await s3Client.send(command);

  const db = getDatabase();
  const result = await db.run(
    `INSERT INTO storage_upload_sessions (upload_id, bucket, object_key, status, expected_sha256_base64)
     VALUES (?, ?, ?, 'initiated', ?)`,
    [UploadId, bucket, key, expectedSha256Base64]
  );

  return {
    sessionId: result.lastID,
    uploadId: UploadId,
    bucket,
    key,
  };
}

/**
 * Issues a presigned URL for one part of an in-progress multipart session.
 * Requires @aws-sdk/s3-request-presigner (added alongside this change —
 * not previously a dependency of this backend).
 */
export async function issuePresignedPartUrl({
  uploadId,
  key,
  partNumber,
  bucket = STORAGE_CONFIG.bucket,
  expiresInSeconds = 900,
}) {
  const command = new UploadPartCommand({
    Bucket: bucket,
    Key: key,
    UploadId: uploadId,
    PartNumber: partNumber,
  });
  return getSignedUrl(s3Client, command, { expiresIn: expiresInSeconds });
}

/**
 * Registers the completion of a multipart session: assembles the object on
 * S3, then checks the resulting checksum against what the session was
 * opened with. A mismatch deletes the just-created object immediately
 * (CompleteMultipartUpload already materialized it, so there is nothing
 * left to "abort" — only to remove) and marks the session
 * `checksum_rejected` rather than leaving a bad object registered as valid.
 */
export async function completeUploadSession({
  sessionId,
  uploadId,
  key,
  bucket = STORAGE_CONFIG.bucket,
  parts,
}) {
  const db = getDatabase();
  const command = new CompleteMultipartUploadCommand({
    Bucket: bucket,
    Key: key,
    UploadId: uploadId,
    MultipartUpload: { Parts: parts },
  });
  const response = await s3Client.send(command);
  const actualSha256Base64 = response.ChecksumSHA256 || null;

  const session = await db.get(
    'SELECT expected_sha256_base64 FROM storage_upload_sessions WHERE id = ?',
    [sessionId]
  );
  const expected = session?.expected_sha256_base64 || null;

  if (expected && actualSha256Base64 && expected !== actualSha256Base64) {
    await s3Client.send(new DeleteObjectCommand({ Bucket: bucket, Key: key }));
    await db.run(
      `UPDATE storage_upload_sessions
       SET status = 'checksum_rejected', actual_sha256_base64 = ?
       WHERE id = ?`,
      [actualSha256Base64, sessionId]
    );
    const error = new Error(
      'Uploaded object checksum does not match the hash the session was opened with; the object has been deleted and was never registered as valid.'
    );
    error.code = 'CHECKSUM_MISMATCH';
    throw error;
  }

  await db.run(
    `UPDATE storage_upload_sessions
     SET status = 'completed', actual_sha256_base64 = ?, completed_at = CURRENT_TIMESTAMP
     WHERE id = ?`,
    [actualSha256Base64, sessionId]
  );

  return { key, bucket, checksum: actualSha256Base64 };
}

/**
 * Garbage-collects multipart sessions that were initiated but never
 * completed or explicitly aborted within ABANDONED_SESSION_THRESHOLD_MS,
 * via S3's own AbortMultipartUpload (which frees the uploaded parts).
 */
export async function abortStaleUploadSessions({
  olderThanMs = ABANDONED_SESSION_THRESHOLD_MS,
} = {}) {
  const db = getDatabase();
  const cutoffIso = new Date(Date.now() - olderThanMs).toISOString();
  const stale = await db.all(
    `SELECT id, upload_id, bucket, object_key FROM storage_upload_sessions
     WHERE status = 'initiated' AND created_at < ?`,
    [cutoffIso]
  );

  const aborted = [];
  for (const session of stale) {
    try {
      await s3Client.send(
        new AbortMultipartUploadCommand({
          Bucket: session.bucket,
          Key: session.object_key,
          UploadId: session.upload_id,
        })
      );
    } catch {
      // Already gone (expired/aborted server-side) or never actually
      // created any parts — either way, proceed to mark it aborted so it
      // stops being swept every cycle.
    }
    await db.run(
      `UPDATE storage_upload_sessions SET status = 'aborted' WHERE id = ?`,
      [session.id]
    );
    aborted.push(session);
  }
  return aborted;
}

/**
 * Nightly reconciliation: lists the bucket under `prefix` and flags any
 * object with no matching 'completed' session row as an orphan, moving it
 * to `quarantined` (not deleted) so a grace period passes before
 * purgeQuarantinedOrphans actually removes it.
 */
export async function reconcileStorageInventory({
  prefix = '',
  bucket = STORAGE_CONFIG.bucket,
  client: injectedClient = s3Client,
} = {}) {
  const db = getDatabase();
  const command = new ListObjectsV2Command({ Bucket: bucket, Prefix: prefix });
  const response = await injectedClient.send(command);
  const objects = response.Contents || [];

  const orphans = [];
  for (const object of objects) {
    const registered = await db.get(
      `SELECT id FROM storage_upload_sessions
       WHERE bucket = ? AND object_key = ? AND status IN ('completed', 'quarantined')`,
      [bucket, object.Key]
    );
    if (registered) continue;

    await db.run(
      `INSERT INTO storage_upload_sessions
         (upload_id, bucket, object_key, status, bytes, quarantined_at)
       VALUES ('orphan-reconciliation', ?, ?, 'quarantined', ?, CURRENT_TIMESTAMP)`,
      [bucket, object.Key, object.Size || 0]
    );
    orphans.push({ key: object.Key, bytes: object.Size || 0 });
  }

  const orphanBytes = await db.get(
    `SELECT COALESCE(SUM(bytes), 0) AS total FROM storage_upload_sessions WHERE status = 'quarantined'`
  );
  storageOrphanBytesGauge.set(Number(orphanBytes?.total || 0));

  return orphans;
}

/**
 * Deletes quarantined orphans whose grace period has fully elapsed.
 */
export async function purgeQuarantinedOrphans({
  graceMs = ORPHAN_QUARANTINE_GRACE_MS,
  client: injectedClient = s3Client,
} = {}) {
  const db = getDatabase();
  const cutoffIso = new Date(Date.now() - graceMs).toISOString();
  const quarantined = await db.all(
    `SELECT id, bucket, object_key, bytes FROM storage_upload_sessions
     WHERE status = 'quarantined' AND quarantined_at < ?`,
    [cutoffIso]
  );

  const purged = [];
  for (const row of quarantined) {
    await injectedClient.send(
      new DeleteObjectCommand({ Bucket: row.bucket, Key: row.object_key })
    );
    await db.run(
      `UPDATE storage_upload_sessions SET status = 'purged', purged_at = CURRENT_TIMESTAMP WHERE id = ?`,
      [row.id]
    );
    purged.push(row);
  }

  const orphanBytes = await db.get(
    `SELECT COALESCE(SUM(bytes), 0) AS total FROM storage_upload_sessions WHERE status = 'quarantined'`
  );
  storageOrphanBytesGauge.set(Number(orphanBytes?.total || 0));

  return purged;
}

/**
 * Computes the storage lifecycle metrics the issue asks for and pushes
 * them into the gauges above so /metrics reflects the current snapshot.
 */
export async function getStorageLifecycleMetrics() {
  const db = getDatabase();
  const counts = await db.get(
    `SELECT
       SUM(CASE WHEN status IN ('aborted', 'checksum_rejected') THEN 1 ELSE 0 END) AS abandoned,
       SUM(CASE WHEN status IN ('completed', 'aborted', 'checksum_rejected') THEN 1 ELSE 0 END) AS resolved
     FROM storage_upload_sessions`
  );
  const abandoned = Number(counts?.abandoned || 0);
  const resolved = Number(counts?.resolved || 0);
  const abandonmentRate = resolved > 0 ? abandoned / resolved : 0;
  storageSessionAbandonmentRate.set(abandonmentRate);

  const orphanBytes = await db.get(
    `SELECT COALESCE(SUM(bytes), 0) AS total FROM storage_upload_sessions WHERE status = 'quarantined'`
  );
  const orphanByteTotal = Number(orphanBytes?.total || 0);
  storageOrphanBytesGauge.set(orphanByteTotal);

  return {
    orphanBytes: orphanByteTotal,
    sessionAbandonmentRate: abandonmentRate,
  };
}

/**
 * StorageService - S3/R2 persistent storage for compiler artifacts and
 * patent registry objects.
 */
export class StorageService {
  constructor(options = {}) {
    this.bucket = options.bucket || STORAGE_CONFIG.bucket;
    this.client = options.client || s3Client;
  }

  /**
   * Upload compiled WASM binary
   * @param {Buffer} wasmBuffer - Compiled WASM content
   * @param {string} contractId - Contract ID
   * @param {object} metadata - Build metadata
   * @returns {Promise<object>} Upload result with key
   */
  async uploadWasmBinary(wasmBuffer, contractId, metadata = {}) {
    const key = generateStorageKey(
      contractId,
      metadata.network || NETWORK.TESTNET,
      ARTIFACT_TYPE.WASM_BINARY,
      metadata.filename || 'contract.wasm'
    );

    await uploadBuffer(wasmBuffer, key, {
      ...metadata,
      artifactType: ARTIFACT_TYPE.WASM_BINARY,
      contractId,
    });

    return {
      key,
      bucket: this.bucket,
      size: wasmBuffer.length,
      contentHash: computeContentHash(wasmBuffer),
    };
  }

  /**
   * Upload build log
   * @param {string|Buffer} logContent - Build log content
   * @param {string} contractId - Contract ID
   * @param {object} metadata - Build metadata
   * @returns {Promise<object>} Upload result
   */
  async uploadBuildLog(logContent, contractId, metadata = {}) {
    const buffer =
      typeof logContent === 'string' ? Buffer.from(logContent) : logContent;
    const key = generateStorageKey(
      contractId,
      metadata.network || NETWORK.TESTNET,
      ARTIFACT_TYPE.BUILD_LOG,
      metadata.filename || 'build.log'
    );

    await uploadBuffer(buffer, key, {
      ...metadata,
      artifactType: ARTIFACT_TYPE.BUILD_LOG,
      contractId,
    });

    return { key, bucket: this.bucket, size: buffer.length };
  }

  /**
   * Upload source map
   * @param {object} sourceMap - Source map content
   * @param {string} contractId - Contract ID
   * @param {object} metadata - Build metadata
   * @returns {Promise<object>} Upload result
   */
  async uploadSourceMap(sourceMap, contractId, metadata = {}) {
    const content = JSON.stringify(sourceMap, null, 2);
    const buffer = Buffer.from(content);
    const key = generateStorageKey(
      contractId,
      metadata.network || NETWORK.TESTNET,
      ARTIFACT_TYPE.SOURCE_MAP,
      metadata.filename || 'source.map'
    );

    await uploadBuffer(buffer, key, {
      ...metadata,
      artifactType: ARTIFACT_TYPE.SOURCE_MAP,
      contractId,
    });

    return { key, bucket: this.bucket, size: buffer.length };
  }

  /**
   * Upload compile metadata
   * @param {object} metadata - Compile metadata
   * @param {string} contractId - Contract ID
   * @returns {Promise<object>} Upload result
   */
  async uploadCompileMetadata(metadata, contractId) {
    const content = JSON.stringify(metadata, null, 2);
    const buffer = Buffer.from(content);
    const key = generateStorageKey(
      contractId,
      metadata.network || NETWORK.TESTNET,
      ARTIFACT_TYPE.COMPILE_METADATA,
      'metadata.json'
    );

    await uploadBuffer(buffer, key, {
      artifactType: ARTIFACT_TYPE.COMPILE_METADATA,
      contractId,
      rustcVersion: metadata.rustcVersion,
      cargoVersion: metadata.cargoVersion,
      timestamp: metadata.timestamp,
    });

    return { key, bucket: this.bucket, size: buffer.length };
  }

  /**
   * Upload contract artifact bundle
   * @param {object} artifact - Contract artifact object
   * @param {string} contractId - Contract ID
   * @param {object} metadata - Additional metadata
   * @returns {Promise<object>} Upload result
   */
  async uploadContractArtifact(artifact, contractId, metadata = {}) {
    const content = JSON.stringify(artifact, null, 2);
    const buffer = Buffer.from(content);
    const key = generateStorageKey(
      contractId,
      metadata.network || NETWORK.TESTNET,
      ARTIFACT_TYPE.CONTRACT_ARTIFACT,
      'artifact.json'
    );

    await uploadBuffer(buffer, key, {
      ...metadata,
      artifactType: ARTIFACT_TYPE.CONTRACT_ARTIFACT,
      contractId,
      sorobanVersion: artifact.sorobanVersion,
    });

    return { key, bucket: this.bucket, size: buffer.length };
  }

  /**
   * Upload a patent document (PDF/Markdown/etc.) and return an IPFS content identifier.
   * @param {Buffer|string} documentContent - Document bytes
   * @param {string} patentId - Patent ID
   * @param {object} metadata - Metadata (filename, mimeType, owner, etc)
   * @returns {Promise<object>} Upload result with CID and hash
   */
  async uploadPatentDocument(documentContent, patentId, metadata = {}) {
    if (!patentId) {
      throw new Error('patentId is required to upload a patent document');
    }
    const buffer =
      typeof documentContent === 'string'
        ? Buffer.from(documentContent)
        : documentContent;
    const cid = computeContentIdentifier(buffer);
    const contentHash = computeContentHash(buffer);
    const key = generatePatentStorageKey(
      PATENT_STORAGE_NAMESPACE.PATENTS,
      patentId,
      ARTIFACT_TYPE.PATENT_DOCUMENT,
      metadata.filename || 'patent.pdf'
    );

    await uploadBuffer(buffer, key, {
      ...metadata,
      artifactType: ARTIFACT_TYPE.PATENT_DOCUMENT,
      patentId,
      cid,
      contentHash,
    });

    return {
      key,
      bucket: this.bucket,
      size: buffer.length,
      cid,
      contentHash,
    };
  }

  /**
   * Upload a licensing escrow evidence bundle.
   * @param {object|string} escrowPayload - Escrow evidence
   * @param {string} licenseId - License ID
   * @param {object} metadata - Metadata
   * @returns {Promise<object>} Upload result
   */
  async uploadLicensingEscrow(escrowPayload, licenseId, metadata = {}) {
    if (!licenseId) {
      throw new Error('licenseId is required to upload an escrow bundle');
    }
    const content =
      typeof escrowPayload === 'string'
        ? escrowPayload
        : JSON.stringify(escrowPayload, null, 2);
    const buffer = Buffer.from(content);
    const contentHash = computeContentHash(buffer);
    const key = generatePatentStorageKey(
      PATENT_STORAGE_NAMESPACE.LICENSING,
      licenseId,
      ARTIFACT_TYPE.LICENSING_ESCROW,
      metadata.filename || 'escrow.json'
    );

    await uploadBuffer(buffer, key, {
      ...metadata,
      artifactType: ARTIFACT_TYPE.LICENSING_ESCROW,
      licenseId,
      contentHash,
    });

    return { key, bucket: this.bucket, size: buffer.length, contentHash };
  }

  /**
   * Upload dispute evidence for the dispute dashboard.
   * @param {object|string} evidence - Dispute evidence
   * @param {string} disputeId - Dispute ID
   * @param {object} metadata - Metadata
   * @returns {Promise<object>} Upload result
   */
  async uploadDisputeEvidence(evidence, disputeId, metadata = {}) {
    if (!disputeId) {
      throw new Error('disputeId is required to upload dispute evidence');
    }
    const content =
      typeof evidence === 'string'
        ? evidence
        : JSON.stringify(evidence, null, 2);
    const buffer = Buffer.from(content);
    const contentHash = computeContentHash(buffer);
    const key = generatePatentStorageKey(
      PATENT_STORAGE_NAMESPACE.DISPUTIES,
      disputeId,
      ARTIFACT_TYPE.DISPUTE_EVIDENCE,
      metadata.filename || 'evidence.json'
    );

    await uploadBuffer(buffer, key, {
      ...metadata,
      artifactType: ARTIFACT_TYPE.DISPUTE_EVIDENCE,
      disputeId,
      contentHash,
    });

    return { key, bucket: this.bucket, size: buffer.length, contentHash };
  }

  /**
   * Upload an IPFS manifest describing a patent document bundle.
   * @param {object} manifest - IPFS manifest object
   * @param {string} patentId - Patent ID
   * @param {object} metadata - Metadata
   * @returns {Promise<object>} Upload result
   */
  async uploadIpfsManifest(manifest, patentId, metadata = {}) {
    if (!patentId) {
      throw new Error('patentId is required to upload an IPFS manifest');
    }
    const content = JSON.stringify(manifest, null, 2);
    const buffer = Buffer.from(content);
    const cid = computeContentIdentifier(buffer);
    const key = generatePatentStorageKey(
      PATENT_STORAGE_NAMESPACE.PATENTS,
      patentId,
      ARTIFACT_TYPE.IPFS_MANIFEST,
      metadata.filename || 'manifest.json'
    );

    await uploadBuffer(buffer, key, {
      ...metadata,
      artifactType: ARTIFACT_TYPE.IPFS_MANIFEST,
      patentId,
      cid,
    });

    return { key, bucket: this.bucket, size: buffer.length, cid };
  }

  /**
   * Upload an arbitrary object (used by the IPFS document cache).
   * @param {string} key - Storage key
   * @param {Buffer|string} content - Object bytes
   * @param {object} metadata - Optional metadata
   * @returns {Promise<object>} Upload result
   */
  async putObject(key, content, metadata = {}) {
    const buffer = typeof content === 'string' ? Buffer.from(content) : content;
    await uploadBuffer(buffer, key, metadata);
    return {
      key,
      bucket: this.bucket,
      size: buffer.length,
      contentHash: computeContentHash(buffer),
    };
  }

  /**
   * Stream an object from a readable stream (for example an HTTP multipart
   * file part) to storage with bounded memory, a streaming byte limit and
   * ETag checksum verification.
   * @param {Readable} stream - Source stream
   * @param {string} key - Storage key
   * @param {object} metadata - Optional metadata
   * @param {object} options - Optional upload options
   * @returns {Promise<object>} Upload result
   */
  async uploadStream(stream, key, metadata = {}, options = {}) {
    return uploadStream(stream, key, metadata, {
      ...options,
      bucket: options.bucket || this.bucket,
      client: options.client || this.client,
    });
  }

  /**
   * Alias for uploadStream.
   */
  async putObjectStream(stream, key, metadata = {}, options = {}) {
    return this.uploadStream(stream, key, metadata, options);
  }

  /**
   * Download an object as a Buffer.
   * @param {string} key - Storage key
   * @returns {Promise<Buffer>}
   */
  async download(key) {
    const command = new GetObjectCommand({ Bucket: this.bucket, Key: key });
    const response = await this.client.send(command);
    return streamToBuffer(response.Body);
  }

  /**
   * Check if an object exists.
   * @param {string} key - Storage key
   * @returns {Promise<boolean>}
   */
  async exists(key) {
    try {
      const command = new HeadObjectCommand({ Bucket: this.bucket, Key: key });
      await this.client.send(command);
      return true;
    } catch (err) {
      if (err.$metadata && err.$metadata.httpStatusCode === 404) {
        return false;
      }
      throw err;
    }
  }

  /**
   * Delete an object.
   * @param {string} key - Storage key
   * @returns {Promise<void>}
   */
  async delete(key) {
    const command = new DeleteObjectCommand({ Bucket: this.bucket, Key: key });
    await this.client.send(command);
  }

  /**
   * List objects under a prefix.
   * @param {string} prefix - Key prefix
   * @returns {Promise<Array<object>>}
   */
  async list(prefix = '') {
    const command = new ListObjectsV2Command({
      Bucket: this.bucket,
      Prefix: prefix,
    });
    const response = await this.client.send(command);
    return response.Contents || [];
  }
}

export const storageService = new StorageService();
export default storageService;
