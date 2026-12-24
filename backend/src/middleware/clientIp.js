// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT

import proxyaddr from 'proxy-addr';
import logger from '../utils/logger.js';

const IPV4_RE = /^(?:(?:25[0-5]|2[0-4]\d|1?\d?\d)(?:\.(?!$)|$)){4}$/;
const IPV6_RE =
  /^(([0-9a-fA-F]{1,4}:){7}[0-9a-fA-F]{1,4}|::1|::ffff:\d{1,3}(?:\.\d{1,3}){3})$/;

// Same ranges Express is configured to trust in server.js.
export const DEFAULT_TRUSTED_PROXIES = ['loopback', 'linklocal', 'uniquelocal'];

export function isValidIp(ip) {
  if (!ip || typeof ip !== 'string') return false;
  const normalized = normalizeIp(ip.trim());
  return IPV4_RE.test(normalized) || IPV6_RE.test(normalized);
}

export function normalizeIp(ip) {
  if (!ip) return '';
  const value = String(ip).trim();
  if (value.startsWith('::ffff:')) {
    return value.slice(7);
  }
  return value;
}

function parseTrustedProxies(value) {
  if (Array.isArray(value)) return value;
  if (typeof value === 'string' && value.trim()) {
    return value
      .split(',')
      .map((entry) => entry.trim())
      .filter(Boolean);
  }
  return DEFAULT_TRUSTED_PROXIES;
}

const DEFAULT_MAX_FORWARDED_HOPS = 20;

function resolveMaxForwardedHops(options) {
  const configured = Number.parseInt(
    options.maxForwardedHops ?? process.env.MAX_FORWARDED_HOPS ?? '',
    10
  );
  return Number.isFinite(configured) && configured > 0
    ? configured
    : DEFAULT_MAX_FORWARDED_HOPS;
}

/**
 * Rebuilds the same hop chain proxyaddr walks — `[directIp, ...XFF entries
 * read right-to-left]` — so the untrusted (fully client-controlled) segment
 * can be inspected for structural anomalies independently of which address
 * proxyaddr ultimately picks.
 */
function buildHopChain(req, directIp) {
  const header = req.headers?.['x-forwarded-for'];
  const raw = Array.isArray(header) ? header.join(',') : header;
  const xffEntries =
    typeof raw === 'string' && raw.trim()
      ? raw
          .split(',')
          .map((entry) => normalizeIp(entry.trim()))
          .filter(Boolean)
          .reverse()
      : [];
  return [directIp, ...xffEntries];
}

/**
 * Index of the first hop the trust function rejects — the same stopping
 * point proxyaddr uses when resolving the client address.
 */
function findTrustBoundary(chain, hopTrust) {
  for (let i = 0; i < chain.length; i += 1) {
    let trusted;
    try {
      trusted = hopTrust(chain[i], i);
    } catch {
      // A malformed address in the chain cannot be trusted either way;
      // treat it the same as an explicit untrusted hop.
      trusted = false;
    }
    if (!trusted) return i;
  }
  return chain.length;
}

/**
 * The client fully controls everything at and beyond the trust boundary
 * (the resolved candidate itself, plus anything further down the chain a
 * client chose to prepend). An excessive hop count or a repeated address in
 * that segment indicates a forged/padded header rather than a real chain of
 * distinct intermediaries, so treat it as tamper evidence.
 */
function detectChainAnomaly(chain, boundary, maxHops) {
  if (chain.length > maxHops) {
    return `hop_count_exceeds_${maxHops}`;
  }
  const untrusted = chain.slice(boundary);
  const seen = new Set();
  for (const addr of untrusted) {
    if (!addr) continue;
    if (seen.has(addr)) return 'duplicate_address_in_untrusted_segment';
    seen.add(addr);
  }
  return null;
}

const compiledTrustCache = new Map();

function compileTrust(list) {
  const cacheKey = list.join(',');
  let trust = compiledTrustCache.get(cacheKey);
  if (!trust) {
    trust = proxyaddr.compile(list);
    compiledTrustCache.set(cacheKey, trust);
  }
  return trust;
}

/**
 * Resolve the client IP without trusting attacker-controlled headers.
 *
 * Forwarding headers are only honoured when the TCP peer is itself a trusted
 * proxy (TRUSTED_PROXIES, default loopback/linklocal/uniquelocal). The
 * X-Forwarded-For chain is then walked right-to-left, skipping trusted hops,
 * so the first untrusted address wins — a client prepending fake entries to
 * the header cannot change the result. `trustProxyHops` additionally caps how
 * many hops may be skipped.
 *
 * CF-Connecting-IP / X-Real-IP are single-value headers set by the edge; they
 * are only read when the peer is trusted.
 */
export function resolveClientIp(req, options = {}) {
  const trustProxy = options.trustProxy ?? process.env.TRUST_PROXY !== 'false';
  const trustProxyHops = Number.parseInt(
    options.trustProxyHops ?? process.env.TRUST_PROXY_HOPS ?? '',
    10
  );
  const trustedProxies = parseTrustedProxies(
    options.trustedProxies ?? process.env.TRUSTED_PROXIES
  );

  const directIp = normalizeIp(
    req.socket?.remoteAddress || req.connection?.remoteAddress || ''
  );
  const fallback = isValidIp(directIp) ? directIp : '0.0.0.0';

  if (!trustProxy || !isValidIp(directIp)) {
    return fallback;
  }

  const trust = compileTrust(trustedProxies);
  if (!trust(directIp, 0)) {
    // Peer is not one of our proxies: every forwarding header is spoofable.
    return fallback;
  }

  const logForensics = (derivedIp, extra) => {
    logger.debug?.('client_ip_resolved', {
      socketIp: directIp,
      derivedIp,
      ...extra,
    });
  };

  const cfConnectingIp = normalizeIp(req.headers?.['cf-connecting-ip'] || '');
  if (isValidIp(cfConnectingIp)) {
    logForensics(cfConnectingIp, { source: 'cf-connecting-ip' });
    return cfConnectingIp;
  }
  const realIp = normalizeIp(req.headers?.['x-real-ip'] || '');
  if (isValidIp(realIp)) {
    logForensics(realIp, { source: 'x-real-ip' });
    return realIp;
  }

  const hopTrust =
    Number.isFinite(trustProxyHops) && trustProxyHops > 0
      ? (addr, i) => i < trustProxyHops && trust(addr, i)
      : trust;

  const maxHops = resolveMaxForwardedHops(options);
  const hopChain = buildHopChain(req, directIp);
  const boundary = findTrustBoundary(hopChain, hopTrust);
  const anomaly = detectChainAnomaly(hopChain, boundary, maxHops);
  if (anomaly) {
    logger.warn?.('client_ip_forwarded_chain_anomaly', {
      socketIp: directIp,
      derivedIp: fallback,
      anomaly,
      hopCount: hopChain.length,
    });
    return fallback;
  }

  let resolved;
  try {
    resolved = proxyaddr(
      {
        headers: req.headers || {},
        connection: { remoteAddress: directIp },
      },
      hopTrust
    );
  } catch {
    return fallback;
  }

  const candidate = normalizeIp(resolved);
  const finalIp = isValidIp(candidate) ? candidate : fallback;
  logForensics(finalIp, { source: 'x-forwarded-for', hopCount: hopChain.length });
  return finalIp;
}

export function clientIpMiddleware(options = {}) {
  return (req, _res, next) => {
    req.clientIp = resolveClientIp(req, options);
    next();
  };
}

export default {
  resolveClientIp,
  clientIpMiddleware,
  isValidIp,
  normalizeIp,
  DEFAULT_TRUSTED_PROXIES,
};
