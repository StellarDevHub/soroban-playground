// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT

import redisService from '../services/redisService.js';
import { getStrategy, hashTagKeyPart } from '../services/rateLimitStrategies.js';
import { resolveFailurePolicy } from '../services/rateLimitFailurePolicy.js';
import { createHttpError } from './errorHandler.js';

/**
 * Production-grade Rate Limiter Middleware
 * @param {Object} options
 * @param {number} options.limit - Max requests in window
 * @param {number} options.windowMs - Window size in milliseconds
 * @param {string} options.strategyName - Strategy name (FixedWindow, SlidingWindowLog, SlidingWindowCounter)
 * @param {string} options.identifier - 'ip', 'apiKey', or 'endpoint'
 */
export const rateLimiter = (options = {}) => {
  const {
    limit = 100,
    windowMs = 60 * 1000,
    strategyName = 'SlidingWindowCounter',
    identifier = 'ip',
    scope = 'global',
  } = options;

  const strategy = getStrategy(strategyName);

  return async (req, res, next) => {
    let id;
    if (identifier === 'apiKey') {
      id = req.headers['x-api-key'] || req.ip;
    } else if (identifier === 'endpoint') {
      id = `${req.ip}:${req.originalUrl}`;
    } else {
      id = req.ip;
    }

    // Hash-tagged so this identity's keys colocate under Redis Cluster,
    // including the two keys slidingWindowCounter's Lua script touches.
    const key = `ratelimit:${strategy.getName()}:${hashTagKeyPart(id)}`;

    try {
      const start = performance.now();
      const result = await strategy.check(redisService, key, limit, windowMs);
      const duration = performance.now() - start;

      // Observability: Log if check exceeds performance threshold
      if (duration > 10) {
        console.warn(`Rate limiter took ${duration.toFixed(2)}ms for ${key}`);
      }

      res.set({
        'X-RateLimit-Limit': limit,
        'X-RateLimit-Remaining': Math.max(0, limit - result.current),
      });

      if (!result.allowed) {
        res.set(
          'Retry-After',
          String(result.retryAfter || Math.ceil(windowMs / 1000))
        );
        return next(
          createHttpError(429, 'Too Many Requests', {
            retryAfter: result.retryAfter,
          })
        );
      }

      next();
    } catch (err) {
      console.error('Rate Limiter Middleware Error:', err);
      if (resolveFailurePolicy(scope) === 'closed') {
        res.set('Retry-After', '5');
        return next(
          createHttpError(
            503,
            'Rate limiter unavailable; failing closed for this scope',
            { scope }
          )
        );
      }
      next(); // Low-risk scopes fail open to maintain availability.
    }
  };
};
