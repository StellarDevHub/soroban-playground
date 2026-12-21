// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT

// Batch-friendly data access for the `templates` table.
// JSON columns (tags, dependencies, functionalities, features) are parsed into
// arrays on read so GraphQL resolvers never have to touch raw SQL strings.
//
// Cache invalidation (#2373): publishing/updating a template emits a Redis
// pub/sub event that bumps a metadata generation counter and purges affected
// cache keys. Responses carry an ETag derived from the generation so clients
// can revalidate cheaply without re-fetching full payloads.

import { getDatabase } from '../database/connection.js';
import redisService from './redisService.js';

// Redis key constants
const TEMPLATE_GEN_KEY = 'templates:generation';
const TEMPLATE_LIST_CACHE_KEY = 'templates:list';
const TEMPLATE_CACHE_PREFIX = 'templates:id:';
const TEMPLATE_PUBLISH_CHANNEL = 'templates:publish';
const TEMPLATE_CACHE_TTL_SECONDS = 300; // 5 min; revalidated on publish

/**
 * Returns the current metadata generation counter.
 * Clients can use this as an ETag — if their stored value matches, the
 * list/detail has not changed since their last fetch.
 */
export async function getTemplateGeneration() {
  try {
    const val = await redisService.get(TEMPLATE_GEN_KEY);
    return val ? String(val) : '0';
  } catch {
    return '0';
  }
}

/**
 * Bumps the generation counter and purges all template cache keys.
 * Called internally on every publish/update event.
 */
async function invalidateTemplateCache(templateId) {
  try {
    await redisService.incr(TEMPLATE_GEN_KEY);
    await redisService.delete(TEMPLATE_LIST_CACHE_KEY);
    if (templateId != null) {
      await redisService.delete(`${TEMPLATE_CACHE_PREFIX}${templateId}`);
    }
  } catch (err) {
    // Cache invalidation failure is non-fatal; stale data will expire via TTL.
    console.warn('[templateService] cache invalidation error:', err.message);
  }
}

/**
 * Subscribe to registry publish events so this process invalidates its cache
 * when another process (or the publish route) emits the event.
 */
(async () => {
  try {
    await redisService.subscribe(TEMPLATE_PUBLISH_CHANNEL, async (message) => {
      try {
        const payload =
          typeof message === 'string' ? JSON.parse(message) : message;
        await invalidateTemplateCache(payload?.templateId ?? null);
      } catch {
        await invalidateTemplateCache(null);
      }
    });
  } catch (err) {
    console.warn('[templateService] pub/sub subscribe error:', err.message);
  }
})();

/**
 * Emit a publish event so all nodes invalidate their caches immediately.
 * Call this after any create/update/delete on the templates registry.
 *
 * @param {number|string|null} templateId - affected template id, or null for a
 *   full-list invalidation (e.g. bulk import).
 */
export async function notifyTemplatePublished(templateId = null) {
  try {
    await redisService.publish(
      TEMPLATE_PUBLISH_CHANNEL,
      JSON.stringify({ templateId, publishedAt: Date.now() })
    );
    // Also invalidate locally in case pub/sub delivery is async.
    await invalidateTemplateCache(templateId);
  } catch (err) {
    console.warn('[templateService] notifyTemplatePublished error:', err.message);
  }
}

function parseJsonArray(value) {
  if (value == null) return [];
  try {
    const parsed = JSON.parse(value);
    return Array.isArray(parsed) ? parsed : [];
  } catch {
    return [];
  }
}

function shapeTemplate(row) {
  if (!row) return null;
  return {
    id: row.id,
    dirName: row.dir_name,
    name: row.name,
    description: row.description,
    category: row.category,
    complexity: row.complexity,
    deploymentStatus: row.deployment_status,
    tags: parseJsonArray(row.tags),
    dependencies: parseJsonArray(row.dependencies),
    functionalities: parseJsonArray(row.functionalities),
    features: parseJsonArray(row.features),
    createdAt: row.created_at,
  };
}

/**
 * Returns all templates ordered by id.
 * Result is cached in Redis; the cache is invalidated on every publish event.
 * The returned object includes a `generation` field usable as an ETag.
 */
export async function listTemplates() {
  try {
    const cached = await redisService.get(TEMPLATE_LIST_CACHE_KEY);
    if (cached) {
      return typeof cached === 'string' ? JSON.parse(cached) : cached;
    }
  } catch {
    // fall through to DB on cache error
  }

  const db = getDatabase();
  const rows = await db.all('SELECT * FROM templates ORDER BY id ASC');
  const templates = rows.map(shapeTemplate);
  const generation = await getTemplateGeneration();
  const result = { templates, generation };

  try {
    await redisService.set(
      TEMPLATE_LIST_CACHE_KEY,
      JSON.stringify(result),
      TEMPLATE_CACHE_TTL_SECONDS
    );
  } catch {
    // non-fatal
  }

  return result;
}

/**
 * Batch-loads templates by id. One SQL query regardless of how many ids are
 * passed. Returns a Map<number, template> keyed by template id.
 * Individual entries are cached in Redis and invalidated on publish.
 */
export async function getTemplatesByIds(ids) {
  if (!ids.length) return new Map();

  const byId = new Map();
  const missing = [];

  // Check Redis for each id first.
  for (const id of ids) {
    try {
      const cached = await redisService.get(`${TEMPLATE_CACHE_PREFIX}${id}`);
      if (cached) {
        const val = typeof cached === 'string' ? JSON.parse(cached) : cached;
        byId.set(String(id), val);
        continue;
      }
    } catch {
      // fall through
    }
    missing.push(id);
  }

  if (missing.length > 0) {
    const placeholders = missing.map(() => '?').join(',');
    const db = getDatabase();
    const rows = await db.all(
      `SELECT * FROM templates WHERE id IN (${placeholders})`,
      missing
    );
    for (const row of rows) {
      const shaped = shapeTemplate(row);
      byId.set(String(row.id), shaped);
      try {
        await redisService.set(
          `${TEMPLATE_CACHE_PREFIX}${row.id}`,
          JSON.stringify(shaped),
          TEMPLATE_CACHE_TTL_SECONDS
        );
      } catch {
        // non-fatal
      }
    }
  }

  return byId;
}
