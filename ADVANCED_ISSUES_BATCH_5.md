# Advanced Issues Batch 5: Backend Issues (#241 - #260)

## Issue #241: [BACKEND] Server-Side Request Forgery (SSRF) Prevention

**Labels:** `backend, ssrf, security, production-critical`

### Description
Backend services make outbound HTTP requests (to Redis, external APIs, Docker API) without SSRF protection, allowing attacker-controlled URLs to force the server to request internal resources (metadata services, private networks).

### Location
`backend/src/services/horizonService.js`:
```javascript
// horizonService.js:unsafe-request
const response = await axios.get(`http://${host}/metadata/v1/metadata`); // SSRF gap
```

### Impact
Attacker forces server to make requests to `169.254.169.254` (AWS metadata) or `10.0.0.0/8` (private network), extracting cloud credentials or scanning internal network topology.

### Required Fix
- Implement allowlist of permitted outbound hosts: `ALLOWED_OUTBOUND_HOSTS = ['redis.internal', 'api.stellar.org']`.
- Block requests to reserved IP ranges: `127.0.0.0/8`, `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`.
- Add URL validation middleware that rejects schemes other than `https://` for external requests.
- Implement `SSRFAttempt` event with `requested_url`, `blocked_reason`, `source_ip` for forensic analysis.

### Reference
OWASP SSRF Prevention Cheat Sheet.

---

## Issue #242: [BACKEND] API Version Deprecation and Migration Strategy

**Labels:** `backend, api-deprecation, production-critical`

### Description
API endpoints lack versioning and deprecation strategy. Removed or changed endpoints break client integrations without notice, causing production integrations to fail.

### Location
`backend/src/routes/`:
```javascript
// routes/:version-less-endpoints
// No /v1/, /v2/ version prefixes on routes
```

### Impact
Clients using previous API version experience breaking changes. No migration path exists for integrators to update their code.

### Required Fix
- Implement API versioning: all routes prefixed with `/api/v1/`, `/api/v2/`.
- Add deprecation headers: `Deprecation: true`, `Sunset: 2025-12-31` on removed endpoints.
- Provide migration guide auto-generation: `GET /api/v1/docs` with version selector.
- Maintain backward compatibility for 12 months after deprecation before removal.
- Emit `ApiVersionDeprecated` event with `old_version`, `new_version`, `migration_path` for tracking.

### Reference
REST API Design Rulebook (Apigee, 2023).

---

## Issue #243: [BACKEND] Message Queue Dead Letter Queue Monitoring and Alerting

**Labels:** `backend, messaging, monitoring, production-critical`

### Description
No monitoring or alerting exists for BullMQ message queues. Failed jobs, delayed processing, and queue depth anomalies go undetected until users report issues.

### Location
`backend/src/services/bullmqDlqService.js`:
```javascript
// bullmqDlqService.js:no-monitoring
// No DLQ depth or failure rate monitoring
```

### Impact
Queue backlogs grow undetected. Critical deployment notifications delayed by hours. No visibility into message processing health.

### Required Fix
- Implement Prometheus metrics for: `queue_depth`, `processing_time`, `failure_rate`, `jobs_processed_total`.
- Set up alerting: `queue_depth > 80% of capacity` triggers PagerDuty alert.
- Add Grafana dashboard: real-time queue health, processing speed, error rates by queue.
- Implement dead man's switch: alert if no jobs processed in last 5 minutes for critical queues.

### Reference
BullMQ Monitoring Guide + Prometheus Best Practices.

---

## Issue #244: [BACKEND] Cache Stampede Protection with Lock Sampling

**Labels:** `backend, cache, dos, production-critical`

### Description
Cache stampede occurs when many concurrent requests miss the cache simultaneously, causing a cascade of database queries that exhaust connection pool and degrade performance.

### Location
`backend/src/middleware/cacheInterceptor.js`:
```javascript
// cacheInterceptor.js:no-stampede-protection
// No cache stampede protection implemented
```

### Impact
Sudden traffic spikes cause 100% cache miss rate, database connection exhaustion, and potential service outage.

### Required Fix
- Implement cache stampede protection: `lock sampling` with `setnx` (set if not exists) for cache keys.
- Configure lock TTL: 30 seconds (sufficient for DB query + result caching).
- If lock acquired: query database, cache result, release lock.
- If lock not acquired: return stale cache value while background query completes.
- Emit `CacheStampedePrevented` event with `key`, `concurrent_requests`, `lock_acquired` for monitoring.

### Reference
Cache Stampede Prevention Patterns (Redis Labs, 2023).

---

## Issue #245: [BACKEND] GDPR Right to Erasure (Delete User Data)

**Labels:** `backend, gdpr, privacy, production-critical`

### Description
Backend lacks implementation of GDPR "right to erasure". User data deletion requests only remove records from one table, leaving orphaned data across 15+ related tables.

### Location
`backend/src/services/userService.js`:
```javascript
// userService.js:partial-delete
async function deleteUserData(userId) {
  await knex('users').where({ id: userId }).del(); // Only one table deleted
}
```

### Impact
Incomplete data deletion violates GDPR compliance, exposes organization to legal liability, and user data persists in logs, backups, and audit tables.

### Required Fix
- Implement `completeUserErasure(userId)` that deletes data across all tables: `users`, `profiles`, `analytics`, `logs` (with anonymization), `backups` (purged after 30 days).
- Add data flow mapping: trace all tables/indexes that store user-identifiable information.
- Implement anonymization functions: replace PII with hashed/encrypted equivalents where full deletion is not possible.
- Add `data_deletion` audit event with `user_id`, `tables_affected`, `records_deleted` for compliance reporting.
- Add 30-day retention period for encrypted deletion logs before permanent purge.

### Reference
GDPR Right to Erasure Compliance Guide (European Data Protection Board, 2023).

---

## Issue #246: [BACKEND] CI/CD Pipeline Security Hardening

**Labels:** `backend, ci-cd, security, production-critical`

### Description
CI/CD pipeline lacks security hardening: no secret scanning, no dependency vulnerability checks, no artifact signing. Compromised pipeline could inject malicious code into production.

### Location
`.github/workflows/ci.yml`:
```yaml
# ci.yml:no-security-checks
# No secret scanning or dependency vulnerability scanning configured
```

### Impact
Compromised CI/CD pipeline leads to supply chain attack, malicious code injection into production deployments, data exfiltration.

### Required Fix
- Integrate `trivy` dependency vulnerability scanning on every PR.
- Add `git-secrets` pre-commit hook to prevent hardcoded credentials in code.
- Implement artifact signing: GPG-sign all Docker images and npm packages.
- Add `snyk/actions/node` scan on every workflow run with `--severity-threshold=high`.
- Emit `PipelineSecurityEvent` with `workflow_run_id`, `event_type`, `action` for audit trail.

### Reference
GitHub Actions Security Hardening Guide.

---

## Issue #247: [BACKEND] Global Request ID Propagation across all Microservices

**Labels:** `backend, observability, production-critical`

### Description
No global request ID propagation exists. Each service generates its own ID, making end-to-end request tracing across microservices impossible.

### Location
`backend/src/middleware/requestId.js`:
```javascript
// requestId.js:no-propagation
// No global request ID middleware
```

### Impact
Debugging cross-service incidents requires manual correlation. MTTI (Mean Time to Investigation) increased significantly.

### Required Fix
- Implement global request ID middleware that generates `uuidv4` and adds to `x-request-id` header on every incoming request.
- Propagate `x-request-id` in all outbound HTTP/gRPC calls via `axios` interceptors and `grpc` metadata.
- Log `request_id` in every structured log statement via Winston transport.
- Add `request_id` to all error responses for client-side correlation.
- Emit `RequestIdGenerated` event with `request_id`, `source_ip`, `endpoint` for audit.

### Reference
Google Distributed Tracing Best Practices.

---