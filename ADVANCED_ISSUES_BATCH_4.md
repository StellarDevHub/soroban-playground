# Advanced Issues Batch 4: Backend Issues (#221 - #240)

## Issue #221: [BACKEND] API Request Size Limits and DoS Protection

**Labels:** `backend, dos, security, production-critical`

### Description
No maximum request size limits exist on API endpoints. Large payloads ( > 10MB ) can be submitted, causing server memory exhaustion and denial-of-service for all connected clients.

### Location
`backend/src/middleware/requestValidator.js`:
```javascript
// requestValidator.js:no-size-limit
// No request size validation configured
```

### Impact
Attacker submits 100MB+ payloads, exhausting server memory, causing OOM kill, and taking all downstream services offline.

### Required Fix
- Implement maximum request body size: `10MB` for `/api/v1/*` endpoints, `1MB` for upload endpoints.
- Add `requestSize` middleware that returns `413 Payload Too Large` with retry-after header.
- Implement nginx/Ingress rate limiting at edge layer: `large_client_header_buffers 4 8k`.
- Emit `RequestRejected` event with `client_id`, `request_size`, `max_allowed` for monitoring.

### Reference
OWASP Dos Cheat Sheet.

---

## Issue #222: [BACKEND] Global Exception Handler with Structured Error Responses

**Labels:** `backend, error-handling, production-critical`

### Description
Unhandled exceptions across backend services return raw error objects or 500 Internal Server Error without structured error details, making client-side error handling and debugging difficult.

### Location
`backend/src/middleware/errorHandler.js`:
```javascript
// errorHandler.js:raw-error
app.use((err, req, res, next) => {
  res.status(500).send({ error: err.message }); // Raw error exposure
});
```

### Impact
Clients cannot differentiate between error types (validation, not found, server error). Security headers missing. Stack traces potentially exposed in production.

### Required Fix
- Implement structured error responses with `error.code`, `error.message`, `error.context`, `error.request_id`.
- Add `request_id` correlation ID propagation via `x-request-id` header.
- Sanitize error messages: never expose stack traces in production; log to file, return generic message to client.
- Add global error analytics: count by error type, source, and frequency for proactive monitoring.

### Reference
Express.js Error Handling Best Practices.

---

## Issue #223: [BACKEND] Environment Variable Validation at Startup

**Labels:** `backend, configuration, production-critical`

### Description
Backend services start without validating required environment variables. Missing or invalid vars cause runtime errors, unpredictable behavior, or silent failures that are difficult to diagnose.

### Location
`backend/src/config/envSchema.js`:
```javascript
// envSchema.js:no-validation
// Environment variables loaded without schema validation
```

### Impact
Service startup failures in production with misleading error messages. Missing REDIS_URL causes cache death. Missing PORT causes port binding conflicts.

### Required Fix
- Implement `joi` or `zod` environment variable schema validation at module load time.
- Required vars: `PORT`, `REDIS_URL`, `NODE_ENV`, `DATABASE_URL`, `JWT_SECRET`.
- Optional vars with defaults: `REDIS_TLS`, `LOG_LEVEL`, `METRICS_EXPORTER`.
- Fail fast at startup with clear error message: `Missing required environment variable: REDIS_URL`.
- Add `.env.example` committed to repo with all required variables documented.

### Reference
The Twelve-Factor App: Environment Configuration.

---

## Issue #224: [BACKEND] Database Connection Pool Health Checks and Circuit Breaker

**Labels:** `backend, database, resilience, production-critical`

### Description
Database connection pool has no health checks or circuit breaker. Stale connections accumulate, and failed queries cause connection leaks that eventually exhaust the pool.

### Location
`backend/src/database/knexfile.js`:
```javascript
// knexfile.js:no-health-check
const knex = require('knex')({
  client: 'pg',
  connection: process.env.DATABASE_URL,
  // No poolHealthCheck or connectionTimeout configured
});
```

### Impact
Connection pool exhaustion causes all database operations to fail, triggering cascading failures across all microservices.

### Required Fix
- Configure `poolHealthCheck: 10000` (check connection every 10 seconds).
- Implement `connectionTimeout: 30000` (abandon query after 30 seconds).
- Add `maxConnectionLifetime: 600000` (replace connections every 10 minutes).
- Implement circuit breaker: pause database operations for 5 minutes on 3 consecutive pool exhaustion events.

### Reference
Knex.js Connection Pool Configuration.

---

## Issue #225: [BACKEND] Centralized Logging with Winston and Log Levels

**Labels:** `backend, logging, observability, production-critical`

### Description
Logging is inconsistent across services: some use `console.log`, others use `winston`, and some use no logging at all. Log levels (error, warn, info, debug) are not standardized.

### Location
`backend/src/logger.js`:
```javascript
// logger.js:inconsistent-logging
console.log('Application started'); // No level, no format standardization
```

### Impact
Log aggregation is impossible. Correlating events across services requires manual log inspection. Debugging production incidents is severely impaired.

### Required Fix
- Standardize on `winston` as the sole logging framework across all services.
- Implement log levels: `error` (0), `warn` (1), `info` (2), `http` (3), `debug` (4).
- Add structured logging: JSON format with `timestamp`, `level`, `message`, `context`, `request_id`.
- Configure Winston transports: `Console` for dev, `File` for production (`app.log`), `HTTP` for log aggregation (Elastic/Datadog).
- Add `request_id` auto-injection via middleware into all log statements.

### Reference
Winston Logging Guide.

---

## Issue #226: [BACKEND] API Authentication with JWT and Refresh Token Rotation

**Labels:** `backend, auth, security, production-critical`

### Description
API authentication uses JWT access tokens without refresh token rotation. Stolen tokens remain valid until absolute expiration (24h), enabling long-lived token abuse.

### Location
`backend/src/middleware/auth.js`:
```javascript
// auth.js:no-refresh-tokens
function authenticateToken(req, res, next) {
  const token = req.headers['authorization']; // No refresh token rotation
  jwt.verify(token, process.env.ACCESS_TOKEN_SECRET, (err, user) => { ... });
}
```

### Impact
Stolen access tokens remain valid for 24 hours, enabling attacker to access all user-scoped endpoints for the token's lifetime.

### Required Fix
- Implement access token short lifespan: 15 minutes with `jwt.sign({...}, secret, { expiresIn: '15m' })`.
- Implement refresh token endpoint with rotation: new refresh token issued on each use, old one invalidated.
- Store refresh tokens in HttpOnly, Secure, SameSite=Strict cookies.
- Add token revocation list (Redis) for immediate invalidation on logout or password change.
- Emit `TokenRotated` event with `user_id`, `old_token_jti`, `new_token_jti` for audit.

### Reference
OWASP Authentication Cheat Sheet.

---

## Issue #227: [BACKEND] CDN Cache Invalidation for Static Asset Updates

**Labels:** `backend, cdn, cache-invalidation, production-critical`

### Description
Static asset updates (frontend builds, Docker images) do not trigger CDN cache invalidation. Users continue receiving stale assets from edge caches for hours after deployment.

### Location
`deploy_all.sh`:
```bash
# deploy_all.sh:no-cdn-invalidation
# No CDN cache purge after deployment
```

### Impact
Production deployment of new frontend version takes 2-4 hours to propagate to all users via CDN, delaying security fixes and feature rollouts.

### Required Fix
- Integrate with Cloudflare/Akamai/CDN API to purge `/` wildcard path after each successful deployment.
- Add `X-Cache-Invalidated: true` header to deployment responses.
- Implement deployment versioning in asset URLs: `/static/js/bundle.[hash].js` with hash changing on each build.
- Add deployment health check that verifies CDN cache invalidation propagated before marking deployment successful.

### Reference
Cloudflare Cache Purge API Documentation.

---

## Issue #228: [BACKEND] Service Mesh (Istio) mTLS and Traffic Policy Configuration

**Labels:** `backend, service-mesh, production-critical`

### Description
No service mesh configuration exists. Inter-service communication is unsecured, and there are no traffic policies for retries, timeouts, or circuit breakers.

### Location
`backend/src/services/meshConfig/`:
```bash
# meshConfig/: directory does not exist
# No Istio VirtualService or DestinationRule configured
```

### Impact
Services communicate over plain HTTP within the cluster. No retry logic causes cascading failures. No timeout policies cause hanging requests.

### Required Fix
- Deploy Istio service mesh with mTLS automatic sidecar injection.
- Configure `DestinationRule` with `tcp`/ `http` timeout policies (3s timeout, 3 retries with exponential backoff).
- Implement `CircuitBreaker` policy: `max connections 1000`, `max pending requests 500`.
- Add traffic splitting for canary deployments: `5%` new version, `95%` stable version.
- Add service mesh observability: `istio-telemetry` with metrics for request count, latency, error rate.

### Reference
Istio Service Mesh Best Practices.

---