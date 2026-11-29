// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT

// Streaming S3 / Cloudflare R2 file storage.
// Uploads HTTP multipart file streams directly to object storage with
// multipart Upload, streaming byte limits and ETag checksum verification.

import crypto from 'crypto';
import { PassThrough, Transform } from 'stream';
import { Upload } from '@aws-sdk/lib-storage';

/** Maximum accepted upload size: 25 MiB, enforced while bytes are streamed. */
export const MAX_UPLOAD_SIZE = 25 * 1024 * 1024;
export const MAX_UPLOAD_BYTES = MAX_UPLOAD_SIZE;
export const MAX_FILE_SIZE = MAX_UPLOAD_SIZE;

/** S3 requires every multipart part except the last to be at least 5 MiB. */
export const DEFAULT_PART_SIZE = 5 * 1024 * 1024;

export class UploadTooLargeError extends Error {
  constructor(size, maxBytes) {
    super(`Upload exceeds the ${maxBytes} byte limit (received ${size} bytes)`);
    this.name = 'UploadTooLargeError';
    this.code = 'UPLOAD_TOO_LARGE';
    this.size = size;
    this.maxBytes = maxBytes;
  }
}

export class ChecksumMismatchError extends Error {
  constructor(message, expected, actual) {
    super(message);
    this.name = 'ChecksumMismatchError';
    this.code = 'CHECKSUM_MISMATCH';
    this.expected = expected;
    this.actual = actual;
  }
}

/**
 * Normalize an S3 ETag for comparison (ETags are usually quoted).
 * @param {string} etag
 * @returns {string}
 */
export function normalizeEtag(etag) {
  if (etag === undefined || etag === null) return '';
  return String(etag).trim().replace(/^"|"$/g, '').toLowerCase();
}

/**
 * Normalize a caller supplied checksum (hex or base64, optional algorithm
 * prefix) so that it can be compared with a computed digest.
 * @param {string} checksum
 * @returns {string} lowercase hex digest
 */
export function normalizeChecksum(checksum) {
  if (checksum === undefined || checksum === null) return '';
  let value = String(checksum).trim().replace(/^"|"$/g, '');
  value = value.replace(/^(sha256|sha-256|md5)[:=]/i, '').toLowerCase();
  if (/^[a-f0-9]{32}$/.test(value) || /^[a-f0-9]{64}$/.test(value)) {
    return value;
  }
  return Buffer.from(value, 'base64').toString('hex');
}

/**
 * Compute the ETag S3/R2 returns for an upload. Single part uploads use the
 * MD5 of the object; multipart uploads use the MD5 of the concatenated binary
 * part digests followed by the part count.
 * @param {Buffer[]} partDigests - binary MD5 digest of each uploaded part
 * @returns {string} unquoted ETag
 */
export function computeExpectedEtag(partDigests) {
  if (partDigests.length === 0) {
    return crypto.createHash('md5').update(Buffer.alloc(0)).digest('hex');
  }
  if (partDigests.length === 1) {
    return partDigests[0].toString('hex');
  }
  const joined = Buffer.concat(partDigests);
  const digest = crypto.createHash('md5').update(joined).digest('hex');
  return `${digest}-${partDigests.length}`;
}

/**
 * A pass-through transform that counts bytes, computes MD5/SHA-256 digests and
 * models the ETag produced by multipart uploads - all without buffering the
 * file in server memory.
 */
export class ChecksumTransform extends Transform {
  constructor({
    maxBytes = MAX_UPLOAD_SIZE,
    partSize = DEFAULT_PART_SIZE,
  } = {}) {
    super();
    if (!Number.isInteger(maxBytes) || maxBytes <= 0) {
      throw new TypeError('maxBytes must be a positive integer');
    }
    if (!Number.isInteger(partSize) || partSize <= 0) {
      throw new TypeError('partSize must be a positive integer');
    }
    this.maxBytes = maxBytes;
    this.partSize = partSize;
    this.bytes = 0;
    this._md5 = crypto.createHash('md5');
    this._sha256 = crypto.createHash('sha256');
    this._partMd5 = crypto.createHash('md5');
    this._partBytes = 0;
    this._partDigests = [];
    this.result = null;
  }

  _transform(chunk, encoding, callback) {
    const buffer = Buffer.isBuffer(chunk)
      ? chunk
      : Buffer.from(chunk, encoding === 'buffer' ? undefined : encoding);

    if (this.bytes + buffer.length > this.maxBytes) {
      return callback(
        new UploadTooLargeError(this.bytes + buffer.length, this.maxBytes)
      );
    }
    this.bytes += buffer.length;
    this._md5.update(buffer);
    this._sha256.update(buffer);

    let offset = 0;
    while (offset < buffer.length) {
      const available = this.partSize - this._partBytes;
      const length = Math.min(available, buffer.length - offset);
      this._partMd5.update(buffer.subarray(offset, offset + length));
      this._partBytes += length;
      offset += length;
      if (this._partBytes === this.partSize) {
        this._partDigests.push(this._partMd5.digest());
        this._partMd5 = crypto.createHash('md5');
        this._partBytes = 0;
      }
    }

    callback(null, buffer);
  }

  _flush(callback) {
    if (this._partBytes > 0) {
      this._partDigests.push(this._partMd5.digest());
      this._partBytes = 0;
    }
    this.result = {
      size: this.bytes,
      md5: this._md5.digest('hex'),
      sha256: this._sha256.digest('hex'),
      partDigests: [...this._partDigests],
      expectedEtag: computeExpectedEtag(this._partDigests),
    };
    callback();
  }

  /** @returns {{size: number, md5: string, sha256: string, expectedEtag: string}} */
  getResult() {
    if (!this.result) {
      throw new Error('Checksum stream has not finished');
    }
    return this.result;
  }
}

/**
 * Verify the ETag returned by S3/R2 against the checksum computed while
 * streaming. A missing ETag is reported in the result as unverified.
 * @param {object} result - Upload.done() result
 * @param {string|string[]} expectedEtag - ETag(s) computed from the bytes
 * @returns {boolean} whether verification was possible
 */
export function verifyEtag(result, expectedEtag) {
  const actual = normalizeEtag(result && (result.ETag || result.etag));
  const candidates = (
    Array.isArray(expectedEtag) ? expectedEtag : [expectedEtag]
  )
    .map(normalizeEtag)
    .filter(Boolean);
  if (!actual) return false;
  if (!candidates.includes(actual)) {
    throw new ChecksumMismatchError(
      `S3 ETag mismatch: expected ${candidates.join(' or ')}, received ${actual}`,
      candidates[0],
      actual
    );
  }
  return true;
}

/**
 * Verify an optional caller supplied checksum against the streamed bytes.
 * @param {string} expectedChecksum
 * @param {string} actualDigest - computed hex digest
 * @returns {void}
 */
export function verifyChecksum(expectedChecksum, actualDigest) {
  if (!expectedChecksum) return;
  const expected = normalizeChecksum(expectedChecksum);
  const actual = normalizeChecksum(actualDigest);
  if (expected !== actual) {
    throw new ChecksumMismatchError(
      `Checksum mismatch: expected ${expected}, received ${actual}`,
      expected,
      actual
    );
  }
}

/**
 * Stream a file directly to S3/R2 with @aws-sdk/lib-storage. The body is
 * never buffered as a whole - bytes are counted and hashed as they flow.
 *
 * @param {object} options
 * @param {object} options.client - S3Client instance
 * @param {import('stream').Readable} options.stream - file content stream
 * @param {string} options.key - object key
 * @param {string} [options.bucket] - destination bucket
 * @param {object} [options.metadata] - object metadata
 * @param {string} [options.contentType] - content MIME type
 * @param {number} [options.maxBytes=MAX_UPLOAD_SIZE] - streaming size limit
 * @param {number} [options.partSize=DEFAULT_PART_SIZE] - multipart part size
 * @param {number} [options.queueSize=4] - concurrent parts
 * @param {number} [options.contentLength] - known length for early rejection
 * @param {string} [options.expectedChecksum] - optional MD5/SHA-256 checksum
 * @param {'md5'|'sha256'} [options.checksumAlgorithm='sha256'] - algorithm
 * @returns {Promise<object>} upload result with integrity metadata
 */
export async function uploadStreamToS3({
  client,
  stream,
  key,
  bucket = process.env.S3_BUCKET ||
    process.env.R2_BUCKET ||
    'soroban-playground',
  metadata = {},
  contentType = 'application/octet-stream',
  maxBytes = MAX_UPLOAD_SIZE,
  partSize = DEFAULT_PART_SIZE,
  queueSize = 4,
  contentLength,
  expectedChecksum,
  checksumAlgorithm = 'sha256',
} = {}) {
  if (!client) throw new TypeError('An S3 client is required');
  if (!key) throw new TypeError('A storage key is required');
  if (!stream || typeof stream.pipe !== 'function') {
    throw new TypeError('A readable file stream is required');
  }
  if (contentLength !== undefined && Number(contentLength) > maxBytes) {
    throw new UploadTooLargeError(Number(contentLength), maxBytes);
  }
  if (!['md5', 'sha256'].includes(checksumAlgorithm)) {
    throw new TypeError(`Unsupported checksum algorithm: ${checksumAlgorithm}`);
  }

  const checksum = new ChecksumTransform({ maxBytes, partSize });
  const body = stream.pipe(checksum);

  const upload = new Upload({
    client,
    params: {
      Bucket: bucket,
      Key: key,
      Body: body,
      ContentType: contentType,
      Metadata: {
        ...metadata,
        uploadedAt: new Date().toISOString(),
      },
    },
    queueSize,
    partSize,
    leavePartsOnError: false,
  });

  let result;
  try {
    result = await upload.done();
  } catch (error) {
    stream.destroy();
    body.destroy();
    throw error;
  }

  const digest = checksum.getResult();
  const etagVerified = verifyEtag(result, [digest.expectedEtag, digest.md5]);
  const actualDigest = checksumAlgorithm === 'md5' ? digest.md5 : digest.sha256;
  verifyChecksum(expectedChecksum, actualDigest);

  const providerChecksum =
    result && (result.ChecksumSHA256 || result.checksumSHA256);
  if (providerChecksum) {
    verifyChecksum(providerChecksum, digest.sha256);
  }

  return {
    ...result,
    key,
    bucket,
    size: digest.size,
    md5: digest.md5,
    sha256: digest.sha256,
    contentHash: digest.sha256,
    etag: normalizeEtag(result && (result.ETag || result.etag)),
    expectedEtag: digest.expectedEtag,
    etagVerified,
  };
}

/** Alias kept for callers that prefer the shorter name. */
export const uploadFileStream = uploadStreamToS3;

/**
 * Extract the first matching file part from an HTTP multipart/form-data
 * request as a readable stream. No part of the file is buffered in memory.
 *
 * @param {import('http').IncomingMessage} request
 * @param {object} [options]
 * @param {string} [options.field='file'] - form field to extract
 * @param {number} [options.maxBytes=MAX_UPLOAD_SIZE] - streaming size limit
 * @returns {Promise<{stream: import('stream').Readable, filename: string,
 *   contentType: string, field: string}>}
 */
export function extractMultipartFile(request, options = {}) {
  const { field = 'file', maxBytes = MAX_UPLOAD_SIZE } = options;
  const header = request && request.headers && request.headers['content-type'];
  const match =
    typeof header === 'string' &&
    /boundary=(?:"([^"]+)"|([^;]+))/i.exec(header);
  if (!match) {
    return Promise.reject(
      new TypeError('Content-Type must be multipart/form-data with a boundary')
    );
  }

  const boundary = `--${(match[1] || match[2]).trim()}`;
  const delimiter = Buffer.from(`\r\n${boundary}`);
  const headerEnd = Buffer.from('\r\n\r\n');
  const output = new PassThrough();
  let pending = Buffer.alloc(0);
  let received = 0;
  let phase = 'preamble';
  let resolvePart;
  let rejectPart;

  const part = new Promise((resolve, reject) => {
    resolvePart = resolve;
    rejectPart = reject;
  });

  const fail = (error) => {
    rejectPart(error);
    process.nextTick(() => output.destroy(error));
    return error;
  };

  const writeBody = (bytes) => {
    if (!bytes.length) return true;
    if (received + bytes.length > maxBytes) {
      fail(new UploadTooLargeError(received + bytes.length, maxBytes));
      return false;
    }
    received += bytes.length;
    output.write(bytes);
    return true;
  };

  const consume = (chunk, callback) => {
    pending = pending.length ? Buffer.concat([pending, chunk]) : chunk;

    if (phase === 'preamble') {
      const start = pending.indexOf(boundary);
      if (start === -1) {
        pending = Buffer.alloc(0);
        return callback();
      }
      pending = pending.subarray(start + boundary.length);
      phase = 'headers';
    }

    if (phase === 'headers') {
      const end = pending.indexOf(headerEnd);
      if (end === -1) {
        if (pending.length > 16 * 1024) {
          return callback(fail(new Error('Multipart headers are too large')));
        }
        return callback();
      }
      const rawHeaders = pending.subarray(0, end).toString('utf8');
      pending = pending.subarray(end + headerEnd.length);

      const disposition =
        /(?:^|\r\n)content-disposition:[^\r\n]*?name="([^"]+)"(?:;\s*filename="([^"]*)")?/i.exec(
          rawHeaders
        );
      const filenameMatch = /filename="([^"]*)"/i.exec(rawHeaders);
      const contentTypeMatch = /content-type:\s*([^\r\n]+)/i.exec(rawHeaders);
      const fieldName = disposition ? disposition[1] : '';
      const filename = filenameMatch ? filenameMatch[1] : '';

      if (fieldName !== field || !filename) {
        const next = pending.indexOf(delimiter);
        if (next === -1) {
          phase = 'skip';
        } else {
          pending = pending.subarray(next + delimiter.length);
          phase = 'headers';
        }
        return callback();
      }

      const info = {
        stream: output,
        filename,
        field: fieldName,
        contentType: contentTypeMatch
          ? contentTypeMatch[1].trim()
          : 'application/octet-stream',
      };
      phase = 'body';
      resolvePart(info);
    }

    if (phase === 'skip') {
      const next = pending.indexOf(delimiter);
      if (next === -1) {
        if (pending.length > delimiter.length) {
          pending = pending.subarray(pending.length - delimiter.length + 1);
        }
        return callback();
      }
      pending = pending.subarray(next + delimiter.length);
      phase = 'headers';
    }

    if (phase === 'body') {
      const next = pending.indexOf(delimiter);
      if (next !== -1) {
        if (!writeBody(pending.subarray(0, next))) return callback();
        pending = pending.subarray(next + delimiter.length);
        output.end();
        phase = 'done';
        return callback();
      }
      const keep = delimiter.length - 1;
      const emit = Math.max(0, pending.length - keep);
      if (!writeBody(pending.subarray(0, emit))) return callback();
      pending = pending.subarray(emit);
    }

    callback();
  };

  const parser = new Transform({
    transform(chunk, encoding, callback) {
      const buffer = Buffer.isBuffer(chunk)
        ? chunk
        : Buffer.from(chunk, encoding === 'buffer' ? undefined : encoding);
      consume(buffer, callback);
    },
    flush(callback) {
      if (phase === 'body' && pending.length) {
        const closing = Buffer.from(`${boundary}--`);
        const end = pending.indexOf(closing);
        if (!writeBody(end === -1 ? pending : pending.subarray(0, end))) {
          return callback();
        }
        output.end();
      } else if (phase !== 'done') {
        output.end();
        if (phase !== 'headers' && phase !== 'skip') {
          rejectPart(new Error(`Multipart field "${field}" was not found`));
        }
      }
      callback();
    },
  });

  request.on('error', fail);
  request.on('aborted', () => fail(new Error('Multipart request was aborted')));
  request.pipe(parser);
  parser.resume();

  return part;
}

/**
 * FileStorageService - streaming uploads to S3/R2.
 */
export class FileStorageService {
  constructor({ client, bucket = process.env.S3_BUCKET } = {}) {
    this.client = client;
    this.bucket = bucket;
  }

  /**
   * Stream a file to object storage.
   * @param {import('stream').Readable} stream
   * @param {string} key
   * @param {object} [options]
   * @returns {Promise<object>}
   */
  async uploadStream(stream, key, options = {}) {
    return uploadStreamToS3({
      ...options,
      client: options.client || this.client,
      bucket: options.bucket || this.bucket,
      stream,
      key,
    });
  }

  /**
   * Stream a file out of an HTTP multipart request directly to object storage.
   * @param {import('http').IncomingMessage} request
   * @param {string} key
   * @param {object} [options]
   * @returns {Promise<object>}
   */
  async uploadMultipart(request, key, options = {}) {
    const { field, maxBytes = MAX_UPLOAD_SIZE, ...rest } = options;
    const file = await extractMultipartFile(request, { field, maxBytes });
    return this.uploadStream(file.stream, key, {
      ...rest,
      maxBytes,
      contentType: rest.contentType || file.contentType,
      metadata: {
        ...(rest.metadata || {}),
        filename: file.filename,
      },
    });
  }
}

export default FileStorageService;
