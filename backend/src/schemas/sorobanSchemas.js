// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT

// Zod schemas for the core compile / deploy / invoke / trace API (issue #1573, #FE-EPIC-19).
//
// z.object() strips unknown keys by default, so anything a client sends that
// is not listed here never reaches a handler — this is the mass-assignment
// defence. Nested free-form maps (invoke args, compile dependencies) are
// checked for dangerous keys by rejectPrototypePollution() in validation.js.

import { z } from 'zod';

// ── Schema versioning & drift detection (issue #2374) ────────────────────────
//
// Every time a field is added, removed, or its constraint is tightened, bump
// SCHEMA_VERSION.  Clients negotiate via the `X-Schema-Version` request header;
// the middleware in validation.js surfaces a 409 when the versions diverge so
// mixed-version deploys degrade explicitly rather than silently.
//
// `detectDrift(clientFields)` accepts the field-name set advertised by a client
// (extracted from the same header) and returns a DriftReport describing any
// fields that exist on one side but not the other.  The report is logged in CI
// and optionally returned in a 409 body so the caller knows exactly which
// fields caused the mismatch.

export const SCHEMA_VERSION = '2';

/**
 * @typedef {{ added: string[], removed: string[] }} DriftReport
 *
 * `added`   — fields present in the backend schema but absent on the client.
 * `removed` — fields the client declared that the backend no longer knows.
 */

/**
 * Extract the flat set of top-level field names from a Zod object schema.
 * Returns an empty Set for non-object schemas so callers can diff safely.
 *
 * @param {z.ZodTypeAny} schema
 * @returns {Set<string>}
 */
export function schemaFieldNames(schema) {
  if (schema instanceof z.ZodObject) {
    return new Set(Object.keys(schema.shape));
  }
  if (schema instanceof z.ZodEffects) {
    return schemaFieldNames(schema.innerType());
  }
  return new Set();
}

/**
 * Compare the backend schema field set against a client-declared field set and
 * return a DriftReport.  An empty `added` and `removed` list means no drift.
 *
 * @param {z.ZodTypeAny} schema  — the authoritative backend schema to check.
 * @param {string[]} clientFields — field names the client claims to know about.
 * @returns {DriftReport}
 */
export function detectDrift(schema, clientFields) {
  const serverFields = schemaFieldNames(schema);
  const clientSet = new Set(clientFields);

  const added = [...serverFields].filter((f) => !clientSet.has(f));
  const removed = [...clientSet].filter((f) => !serverFields.has(f));

  return { added, removed };
}

/**
 * Returns true when the given DriftReport has no divergences.
 *
 * @param {DriftReport} report
 * @returns {boolean}
 */
export function isDriftFree(report) {
  return report.added.length === 0 && report.removed.length === 0;
}

const IDENTIFIER_RE = /^[a-zA-Z_][a-zA-Z0-9_]*$/;
// Stellar StrKey contract IDs: 'C' + 55 base32 characters.
const CONTRACT_ID_RE = /^C[A-Z2-7]{55}$/;
const NETWORK_RE = /^[a-zA-Z0-9][a-zA-Z0-9_-]{0,31}$/;
// Identity alias (stellar keys) or a G/S StrKey — never a CLI flag.
const SOURCE_ACCOUNT_RE = /^[a-zA-Z0-9_][a-zA-Z0-9_-]{0,63}$/;
// 64-char lowercase hex — Stellar transaction hash.
const TX_HASH_RE = /^[0-9a-f]{64}$/;
const MAX_BATCH_SIZE = 20;

function requiredString(field, message) {
  return z.string({
    message: `${field} is required`,
    required_error: `${field} is required`,
    invalid_type_error: message || `${field} must be a string`,
  });
}

const optional = (schema) => schema.nullish().transform((v) => v ?? undefined);

export const contractId = (field = 'contractId') =>
  requiredString(field, `${field} must be a valid Stellar contract ID`).regex(
    CONTRACT_ID_RE,
    `${field} must be a valid Stellar contract ID`
  );

export const functionName = (field = 'functionName') =>
  requiredString(field, `${field} must be a valid identifier`)
    .max(64, `${field} must be at most 64 characters`)
    .regex(IDENTIFIER_RE, `${field} must be a valid identifier`);

export const network = (field = 'network') =>
  z
    .string({ invalid_type_error: `${field} must be a string` })
    .regex(NETWORK_RE, `${field} must be a valid network name`);

export const sourceAccount = (field = 'sourceAccount') =>
  z
    .string({ invalid_type_error: `${field} must be a string` })
    .regex(
      SOURCE_ACCOUNT_RE,
      `${field} must be an identity name or public key`
    );

export const invokeArgs = z
  .record(
    z.string().regex(IDENTIFIER_RE, 'args keys must be valid identifiers'),
    z.unknown(),
    { invalid_type_error: 'args must be an object' }
  )
  .refine((value) => Object.keys(value).length <= 64, {
    message: 'args may contain at most 64 entries',
  });

const wasmPath = (field) =>
  requiredString(field)
    .min(1, `${field} is required`)
    .max(1024, `${field} must be at most 1024 characters`)
    .refine((value) => !value.includes('\0'), {
      message: `${field} must not contain NUL bytes`,
    });

const contractName = (field) =>
  requiredString(field)
    .min(1, `${field} is required`)
    .max(128, `${field} must be at most 128 characters`);

// ── Invoke ──────────────────────────────────────────────────────────────────

export const invokeBodyV1 = z.object({
  contractId: contractId('contractId'),
  functionName: functionName('functionName'),
  args: optional(invokeArgs),
  network: optional(network('network')),
  sourceAccount: optional(sourceAccount('sourceAccount')),
});

export const invokeBodyV2 = z.object({
  contract_id: contractId('contract_id'),
  function_name: functionName('function_name'),
  args: optional(invokeArgs),
  network: optional(network('network')),
  source_account: optional(sourceAccount('source_account')),
});

// ── Trace ───────────────────────────────────────────────────────────────────
// Interactive transaction call graph / stack trace canvas (FE-EPIC-19).
// Accepts either a transaction hash (fetched from the network) or an inline
// invocation result envelope produced by the invoke endpoint.

// ── Deploy ──────────────────────────────────────────────────────────────────

export const deployBodyV1 = z.object({
  wasmPath: wasmPath('wasmPath'),
  contractName: contractName('contractName'),
  network: optional(network('network')),
  sourceAccount: optional(sourceAccount('sourceAccount')),
  preflight: z
    .object({
      salt: z.string().regex(/^[a-fA-F0-9]{64}$/),
      expectedWasmHash: z
        .string()
        .regex(/^[a-f0-9]{64}$/)
        .optional(),
      mainnetConfirmed: z.boolean().optional(),
    })
    .optional(),
});

export const deployBodyV2 = z.object({
  wasm_path: wasmPath('wasm_path'),
  contract_name: contractName('contract_name'),
  network: optional(network('network')),
});

const batchIdSchema = optional(
  z
    .string({ invalid_type_error: 'batchId must be a string' })
    .regex(/^[a-zA-Z0-9_-]{1,64}$/, 'batchId must be a valid identifier')
);

const nonEmptyBatch = (item) =>
  z
    .array(item, {
      required_error: 'contracts must be a non-empty array',
      invalid_type_error: 'contracts must be a non-empty array',
    })
    .min(1, 'contracts must be a non-empty array')
    .max(
      MAX_BATCH_SIZE,
      `contracts may contain at most ${MAX_BATCH_SIZE} items`
    );

export const deployBatchBodyV1 = z.object({
  batchId: batchIdSchema,
  contracts: nonEmptyBatch(
    z.object({
      id: optional(z.string().max(128)),
      contractName: optional(z.string().max(128)),
      wasmPath: optional(z.string().max(1024)),
      network: optional(network('network')),
      sourceAccount: optional(sourceAccount('sourceAccount')),
    })
  ),
});

export const deployBatchBodyV2 = z.object({
  batch_id: batchIdSchema,
  contracts: nonEmptyBatch(
    z.object({
      contract_name: optional(z.string().max(128)),
      wasm_path: optional(z.string().max(1024)),
    })
  ),
});

// ── Compile ─────────────────────────────────────────────────────────────────
// Source size and dependency contents are enforced by the handlers
// (config.compile.maxSourceBytes / sanitizeDependenciesInput); the schemas
// pin the accepted shape and drop everything else.

const sourceField = optional(
  z.string({ invalid_type_error: 'code must be a string' })
);
const dependenciesField = optional(
  z.record(z.string(), z.unknown(), {
    invalid_type_error: 'dependencies must be an object',
  })
);

export const compileBody = z.object({
  code: sourceField,
  source: sourceField,
  sourceCode: sourceField,
  contractName: optional(z.string().max(128)),
  dependencies: dependenciesField,
});

export const compileBatchBody = z.object({
  contracts: z
    .array(
      z.object({
        code: sourceField,
        dependencies: dependenciesField,
      }),
      {
        required_error: 'contracts must be a non-empty array',
        invalid_type_error: 'contracts must be a non-empty array',
      }
    )
    .min(1, 'contracts must be a non-empty array'),
});

export const jobIdParams = z.object({
  jobId: z
    .string()
    .regex(/^[a-zA-Z0-9_-]{1,128}$/, 'jobId must be a valid job identifier'),
});

// ── Trace ───────────────────────────────────────────────────────────────────

export const traceIdParams = z.object({
  traceId: z
    .string()
    .regex(
      /^[a-zA-Z0-9_-]{1,128}$/,
      'traceId must be a valid trace identifier'
    ),
});

const traceFrameSchema = z.object({
  contractId: optional(contractId('contractId')),
  functionName: optional(functionName('functionName')),
  args: optional(invokeArgs),
  gas: optional(
    z
      .number({ invalid_type_error: 'gas must be a number' })
      .int('gas must be an integer')
      .nonnegative('gas must be non-negative')
  ),
  error: optional(z.string().max(2048)),
  children: optional(z.array(z.lazy(() => traceFrameSchema)).max(256)),
});

export const traceBodyV1 = z
  .object({
    txHash: optional(
      z
        .string({ invalid_type_error: 'txHash must be a string' })
        .regex(TX_HASH_RE, 'txHash must be a valid Stellar transaction hash')
    ),
    network: optional(network('network')),
    sourceAccount: optional(sourceAccount('sourceAccount')),
    frame: optional(traceFrameSchema),
  })
  .refine((value) => value.txHash !== undefined || value.frame !== undefined, {
    message: 'either txHash or frame must be provided',
  });

export const traceBodyV2 = z
  .object({
    tx_hash: optional(
      z
        .string({ invalid_type_error: 'tx_hash must be a string' })
        .regex(TX_HASH_RE, 'tx_hash must be a valid Stellar transaction hash')
    ),
    network: optional(network('network')),
    source_account: optional(sourceAccount('source_account')),
    frame: optional(traceFrameSchema),
  })
  .refine((value) => value.tx_hash !== undefined || value.frame !== undefined, {
    message: 'either tx_hash or frame must be provided',
  });
