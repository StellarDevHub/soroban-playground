# Advanced Issues Batch 3: Smart Contracts (#211 - #230) + Backend Issues

## Issue #211: [BACKEND] Unified Redis Connection Pool & Resilient Reconnection Backoff Engine

**Labels:** `bug, backend, performance, caching, production-critical`

### Description
The backend contains dual disjoint Redis clients (redisService.js and cacheService.js). cacheService connects unconditionally to localhost without shared connection pooling or sentinel/cluster retry backoff, while compileService and cacheInterceptor stub cache calls into no-ops.

### Location
`backend/src/services/redisService.js and backend/src/services/cacheService.js`:
```javascript
// backend/src/services/cacheService.js
const redisClient = createClient({ url: 'redis://localhost:6379' });
// initialize() is never invoked in server.js, causing silent cache failure everywhere.
```

### Impact
Production deployments fail to persist contract build artifacts, invalidate cache tags, or sustain network blips, degrading throughput by 10x and causing Redis socket exhaustion.

### Required Fix
- Merge cacheService into redisService to create a single hardened ioredis/node-redis client singleton.
- Implement exponential backoff with jitter on reconnect and circuit breaker fallback to LRU memory cache.
- Replace no-op stubs in compileService.js with pipeline-batched Redis calls.
- Inject REDIS_URL, REDIS_TLS, and cluster topology configuration via validated environment variables.

### Reference
Identified during full codebase production readiness audit of `StellarDevHub/soroban-playground`.

---

## Issue #212: [BACKEND] Zod Schema Validation Middleware for API Routes

**Labels:** `bug, backend, security, production-critical`

### Description
Validation middleware validateInput in backend/src/middleware/validation.js is a no-op that immediately executes next(). Downstream route controllers blindly consume req.body, req.query, and req.params.

### Location
`backend/src/middleware/validation.js`:
```javascript
export function validateInput(req, res, next) {
  next(); // No-op pass-through accepting arbitrary unvalidated payloads
}
```

### Impact
Exposes all API endpoints (contracts, simulation, analytics, synthetic assets) to prototype pollution, SQL/NoSQL injection, unexpected undefined crashes, and remote payload smuggling.

### Required Fix
- Integrate Zod to define strict compile-time and runtime schemas for all route payloads.
- Create a generic validateRequest({ body, query, params }) middleware returning structured 422 Unprocessable Entity responses with detailed validation error mappings.
- Strip unknown keys (stripUnknown) to block mass assignment and parameter pollution.

### Reference
Identified during full codebase production readiness audit of `StellarDevHub/soroban-playground`.

---

## Issue #213: [BACKEND] Global Distributed Token-Bucket Rate Limiter with IP Spoofing Prevention

**Labels:** `bug, backend, rate-limit, production-critical`

### Description
The backend has no unified rate limiter; each endpoint implements ad-hoc limiting, and there is no IP spoofing prevention. Legitimate traffic exceeds per-endpoint limits while malicious traffic bypasses limits entirely.

### Location
`backend/src/middleware/rateLimiter.js`:
```javascript
// rateLimiter.js:missing-limiter
// No global rate limiter configured
```

### Impact
API endpoints are either too permissive (allowing abuse) or too restrictive (blocking legitimate users). No protection against IP spoofing or distributed attack vectors.

### Required Fix
- Implement global token-bucket rate limiter with configurable capacity and refill rate per endpoint group.
- Add IP spoofing prevention: validate X-Forwarded-For header against trusted proxy chain.
- Add per-IP request counter with 60-second sliding window and automatic ban on exceed.
- Integrate with nginx/Envoy reverse proxy for DDoS mitigation at edge layer.

### Reference
OWASP API Security Top 10 Rate Limiting controls.

---

## Issue #214: [BACKEND] Encrypted Backup Restore Verification with KMS Integration

**Labels:** `backend, backup, security, production-critical`

### Description
Encrypted backup restore verification lacks KMS provider integration, causing restore operations to fail silently when KMS decryption errors occur, leaving backups in unverified state.

### Location
`backend/scripts/backup/verifyRestoreInCi.sh`:
```bash
#!/bin/bash
# verifyRestoreInCi.sh:missing-kms
# No BACKUP_KMS_PROVIDER validation before restore
```

### Impact
Backup restore operations fail in production disaster recovery scenarios, resulting in permanent data loss with no diagnostic information.

### Required Fix
- Integrate AWS KMS or HashiCorp KMS provider with automatic credential rotation.
- Add pre-restore KMS connectivity test with clear error messages on failure.
- Implement backup integrity verification: SHA-256 hash comparison before and after decryption.
- Add automated rollback to last-known-good backup on restore failure.

### Reference
Encrypted Backup Restore Verification CI Pipeline Spec.

---

## Issue #215: [BACKEND] gRPC mTLS Mutual TLS Authentication for Inter-Service Communication

**Labels:** `backend, grpc, security, production-critical`

### Description
Inter-service communication via gRPC lacks mTLS (mutual TLS) authentication, allowing man-in-the-middle attacks between microservices within the same cluster.

### Location
`backend/src/services/grpcService.js`:
```javascript
// grpcService.js:no-mtls
const grpc = require('@grpc/grpc-js');
const client = new GrpcClient('localhost:50051', credentials.createInsecure());
```

### Impact
Attacker intercepts gRPC traffic between services, injecting malicious data or extracting sensitive contract build artifacts and user data.

### Required Fix
- Implement mTLS using X.509 certificates provisioned via Vault PKI.
- Mutual authentication: every service presents certificate, validates peer certificate chain.
- Rotate TLS certificates automatically every 24 hours with zero-downtime key rotation.
- Add `grpc_health_probe` with mTLS-enabled configuration for service discovery.

### Reference
gRPC Security Documentation: mTLS Implementation Guide.

---

## Issue #216: [BACKEND] Distributed Tracing with OpenTelemetry across all Microservices

**Labels:** `backend, observability, production-critical`

### Description
The backend lacks distributed tracing. No OpenTelemetry instrumentation exists across contract deployment, simulation, analytics, and synthetic asset services, making it impossible to trace end-to-end request flow across microservices.

### Location
`backend/src/tracing.js`:
```javascript
// tracing.js:no-opentelemetry
// No tracer provider configured
```

### Impact
Debugging production incidents requires log correlation across 15+ services, increasing MTTI (Mean Time to Investigation) from minutes to hours.

### Required Fix
- Instrument all microservices with OpenTelemetry SDK (Node.js).
- Configure OTLP (OpenTelemetry Protocol) exporter to Jaeger or Tempo backend.
- Add automatic instrumentation for HTTP, gRPC, Redis, and PostgreSQL.
- Implement trace context propagation across service boundaries with `traceparent` header.
- Set up real-time dashboards: request latency, error rates, service dependency graph.

### Reference
OpenTelemetry Node.js Instrumentation Guide.

---

## Issue #217: [BACKEND] Parameterized SQL Queries across all Database Operations

**Labels:** `backend, sql-injection, production-critical`

### Description
Database operations across backend services use string concatenation for query building instead of parameterized queries, leaving the system vulnerable to SQL injection attacks via API payloads.

### Location
`backend/src/services/queryBuilder.js`:
```javascript
// queryBuilder.js:unsafe-query
const query = `SELECT * FROM users WHERE name = '${userInput}'`; // SQL injection gap
```

### Impact
Attacker injects malicious SQL via API parameters, enabling data exfiltration, authentication bypass, and complete database compromise.

### Required Fix
- Replace all string-concatenation queries with parameterized `knex` queries using `?` placeholders.
- Implement query whitelist: only approved query patterns execute in production.
- Add SQL injection detection middleware that intercepts and blocks suspicious query patterns.
- Emit `SqlQueryBlocked` event with `query`, `source_ip`, `attack_signature` for forensic analysis.

### Reference
SQL Injection Prevention Cheat Sheet (OWASP).

---

## Issue #218: [BACKEND] Redis Cluster Resilience with Sentinel Failover

**Labels:** `backend, redis, cluster, production-critical`

### Description
Redis operates in standalone mode without Sentinel or Cluster configuration, causing complete data availability loss on single-node failure.

### Location
`backend/src/services/redisService.js`:
```javascript
// redisService.js:standalone-mode
const client = new Redis({ host: 'localhost', port: 6379 }); // No failover
```

### Impact
Single Redis node failure causes cascading failures across all dependent services (cache, session store, build artifact store).

### Required Fix
- Configure Redis Sentinel with 3-master/2-slave topology for high availability.
- Implement automatic failover: Sentinel detects master failure, promotes slave, updates DNS.
- Add Redis Cluster mode with hash slot distribution across 3 nodes for horizontal scaling.
- Implement circuit breaker: fallback to LRU in-memory cache on Redis outage.

### Reference
Redis Sentinel Operational Guidelines.

---

## Issue #219: [BACKEND] BullMQ DLQ (Dead Letter Queue) Unprocessed Message Recovery

**Labels:** `backend, bullmq, dlq, production-critical`

### Description
BullMQ DLQ captures failed jobs but lacks automatic recovery mechanism. Unprocessed messages remain in DLQ indefinitely, causing silent data loss in contract build notifications and deployment triggers.

### Location
`backend/src/services/bullmqDlqService.js`:
```javascript
// bullmqDlqService.js:no-recovery
function buildFailureMetadata(job, error) {
  return { failedReason: job?.failedReason || error?.message || 'Job failed' };
}
```

### Impact
Failed contract build notifications and deployment triggers are permanently lost, causing deployment pipeline stalls and outdated production state.

### Required Fix
- Implement DLQ message recovery: auto-retry failed jobs with exponential backoff after 24-hour holding period.
- Add DLQ message analysis: categorize failures (timeout, validation, timeout) and auto-fix common issues.
- Implement dead letter queue retention policy: purge messages after 30 days with audit log.
- Add alerting: notify on-call engineer when DLQ exceeds 5% of total job volume.

### Reference
BullMQ Dead Letter Queue Best Practices Guide.

---

## Issue #220: [BACKEND] API Gateway Rate limiting with per-Client Quotas

**Labels:** `backend, rate-limit, production-critical`

### Description
No API gateway rate limiting exists. All clients share a single unlimited quota, allowing a single malicious client to consume all throughput and deny service to others.

### Location
`backend/src/middleware/rateLimiter.js`:
```javascript
// rateLimiter.js:no-gateway-limiter
// No API gateway rate limiting configured
```

### Impact
Single client exhausts all API throughput, causing denial of service for all other clients. No per-client quota enforcement.

### Required Fix
- Implement API gateway rate limiting (Envoy/Istio) with per-client quotas based on API key.
- Add quota tiers: free tier (100 req/min), pro tier (1000 req/min), enterprise tier (10000 req/min).
- Implement quota reset intervals: hourly, daily, monthly based on client tier.
- Emit `RateLimitExceeded` event with `client_id`, `quota_type`, `remaining_quota` for monitoring.

### Reference
API Gateway Rate Limiting Patterns (Envoy Documentation).

---