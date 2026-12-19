import sqlite3 from 'sqlite3';
import { open } from 'sqlite';
import path from 'path';
import { fileURLToPath } from 'url';
import { createSpan } from '../utils/tracing.js';
import { dbQueryDuration, dbQueriesTotal } from '../routes/metrics.js';
import { registerRotationTarget } from '../services/credentialRotationService.js';

const filename = fileURLToPath(import.meta.url);
const dirname = path.dirname(filename);

let db = null;

function enhanceDatabaseError(error, context) {
  const detail = context ? ` (${context})` : '';
  const enhanced = new Error(
    `Database initialization error${detail}: ${error.message}`
  );
  enhanced.cause = error;
  enhanced.code = error.code;
  return enhanced;
}

// Opens a fresh database handle and applies the schema. Used by both the
// initial boot and runtime credential rotation (where we open the new handle
// before swapping it in).
async function openDatabase(options = {}) {
  const {
    filename = path.join(dirname, 'database.sqlite'),
    schemaPath = path.join(dirname, 'schema.sql'),
    seedSampleData = process.env.SEED_SAMPLE_DATA !== 'false',
  } = options;

  const handle = await open({
    filename,
    driver: sqlite3.Database,
  });

  // WAL mode allows readers to proceed without blocking during writes (e.g. index building)
  await handle.run('PRAGMA journal_mode = WAL');
  await handle.run('PRAGMA synchronous = NORMAL');

  // Query Profiling & Slow Query Logging
  const thresholdMs = process.env.SLOW_QUERY_THRESHOLD_MS
    ? parseInt(process.env.SLOW_QUERY_THRESHOLD_MS, 10)
    : 50;
  const methodsToWrap = ['run', 'get', 'all', 'exec'];

  methodsToWrap.forEach((method) => {
    const original = handle[method].bind(handle);
    handle[method] = async function (...args) {
      const query = args[0];
      const params = args.slice(1);
      const queryStr = typeof query === 'string' ? query : 'unknown';

      const span = createSpan(`db.${method}`, {
        'db.system': 'sqlite',
        'db.operation': method,
        'db.statement': queryStr,
      });

      const startTime = process.hrtime.bigint();
      const startHrTime = process.hrtime();
      const traceId =
        span?.spanContext()?.traceId ||
        Math.random().toString(36).substring(2, 15);

      try {
        const result = await original(...args);
        span?.setStatus?.({ code: 1 });
        const [secs, nanos] = process.hrtime(startHrTime);
        const durationSec = secs + nanos / 1e9;
        try {
          dbQueryDuration?.observe?.(
            { operation: method, status: 'success' },
            durationSec
          );
          dbQueriesTotal?.inc?.({ operation: method, status: 'success' });
        } catch (_) {}
        return result;
      } catch (err) {
        span?.setStatus?.({ code: 2, message: err.message });
        span?.recordException?.(err);
        const [secs, nanos] = process.hrtime(startHrTime);
        const durationSec = secs + nanos / 1e9;
        try {
          dbQueryDuration?.observe?.(
            { operation: method, status: 'error' },
            durationSec
          );
          dbQueriesTotal?.inc?.({ operation: method, status: 'error' });
        } catch (_) {}
        throw err;
      } finally {
        span?.end?.();
        const endTime = process.hrtime.bigint();
        const durationMs = Number(endTime - startTime) / 1000000;

        if (durationMs > thresholdMs) {
          const query = args[0];
          const params = args.slice(1);

          console.warn(
            JSON.stringify({
              level: 'warn',
              message: 'Slow query detected',
              traceId,
              durationMs,
              query: typeof query === 'string' ? query : 'unknown',
              params,
            })
          );

          if (
            typeof query === 'string' &&
            query
              .trim()
              .toUpperCase()
              .match(/^(SELECT|UPDATE|DELETE|INSERT)/)
          ) {
            try {
              const plan = await original(
                `EXPLAIN QUERY PLAN ${query}`,
                ...params
              );
              console.warn(
                JSON.stringify({
                  level: 'warn',
                  message: 'Slow query plan',
                  traceId,
                  plan,
                })
              );
            } catch (e) {
              // ignore
            }
          }
        }
      }
    };
  });
  const { withCacheBusting } = await import('./cacheInterceptor.js');
  const { wrapPreparedDatabase } = await import('./safeQuery.js');
  const wrappedHandle = wrapPreparedDatabase(withCacheBusting(handle));

  // Schema execution moved to knex migrations

  return wrappedHandle;
}

export async function initializeDatabase(options = {}) {
  if (db) return db;

  try {
    db = await openDatabase(options);
    registerDatabaseRotationTarget();
    console.log('Database initialized successfully');
    return db;
  } catch (error) {
    if (db) {
      await db.close().catch(() => {});
      db = null;
    }
    console.error(error.message);
    throw error;
  }
}

/**
 * Reconnects the database without a restart (for credential rotation). Opens the
 * new handle first, swaps it in atomically, then closes the old handle after a
 * grace period — SQLite has no connection pool to drain, so the delay lets any
 * request that already captured the old handle finish.
 */
export async function refreshDatabaseConnection(options = {}) {
  const { graceMs = 5000, ...openOptions } = options;
  const next = await openDatabase(openOptions);
  const previous = db;
  db = next; // atomic swap

  if (previous && previous !== next) {
    const timer = setTimeout(() => {
      previous.close().catch(() => {});
    }, graceMs);
    if (timer.unref) timer.unref();
  }

  return db;
}

export function getDatabase() {
  if (!db) {
    throw new Error(
      'Database not initialized. Call initializeDatabase() first.'
    );
  }
  return db;
}

export async function closeDatabase() {
  if (db) {
    await db.close();
    db = null;
  }
}

/**
 * Registers this connection as the "database" credential-rotation target.
 * `refreshDatabaseConnection` already did the hard part (atomic swap + grace
 * -period close of the old handle) before credentialRotationService.js
 * existed — this just adds the dual-credential KMS envelope, the
 * readiness check (open the candidate file and run a trivial query before
 * anything live swaps to it), and the cluster-wide staggered-rollout lock
 * on top of it.
 *
 * Note: `backend/src/database/pool.js` is a separate, optional PostgreSQL
 * read-replica layer that nothing in this backend currently calls
 * `initPool()` on — it registers itself under the distinct
 * "database-pg-replica-pool" kind rather than "database" so the two don't
 * collide if that layer is ever wired up.
 */
export function registerDatabaseRotationTarget() {
  registerRotationTarget('database', {
    readinessCheck: async (filename) => {
      const probe = await openDatabase({ filename, seedSampleData: false });
      try {
        await probe.get('SELECT 1');
      } finally {
        await probe.close().catch(() => {});
      }
    },
    applyRotation: async (filename) => {
      await refreshDatabaseConnection({ filename });
    },
  });
}
