# Advanced Issues Batch 8: Mixed Issues (#301 - #320)

## Issue #301: [INFRA] Kubernetes Resource Requests and Limits Configuration

**Labels:** `infrastructure, kubernetes, production-critical`

### Description
Containers run without Kubernetes resource requests and limits. Pods can consume unbounded CPU/memory, causing node OOM and impacting all workloads on the same node.

### Location
`docker-compose.local-rpc.yml`:
```yaml
# No resources: field under containers
redis:
  image: redis:7-alpine
  # No: resources:
  #   limits:
  #     memory: "512Mi"
  #     cpu: "500m"
```
```

### Impact
Noisy neighbor problem: one container exhausts node resources, causing cascading failures across all Soroban Playground services.

### Required Fix
- Add `resources.limits` and `resources.requests` to all container definitions in `docker-compose.local-rpc.yml` and `docker-compose.yml`.
- Configure `requests.memory: "256Mi", `limits.memory: "512Mi"` for Redis, `requests.cpu: "250m", `limits.cpu: "500m"` for backend services.
- Implement HorizontalPodAutoscaler (HPA) for deployment-based auto-scaling: `targetCPUUtilizationPercentage: 70`.
- Add `PodDisruptionBudget` with `minAvailable: 2` for critical stateful services.
- Emit `KubernetesResourcesConfigured` event with `resource_type`, `namespace`, `limits` for audit.

### Reference
Kubernetes Resource Management Best Practices.

---

## Issue #302: [INFRA] Prometheus Alertmanager Routing and Inhibition Rules

**Labels:** `infrastructure, monitoring, production-critical`

### Description
Prometheus Alertmanager lacks routing rules and inhibition. All alerts go to single Slack channel, no escalation, no suppression of transient failures.

### Location
`monitoring/alertmanager/`:
```yaml
# alertmanager/: no routing.yml configured
# receiver: only #general Slack channel
```
```

### Impact
Critical alerts (database down, security incidents) lost in noise of transient warnings (cache miss, high memory). MTTI increased. On-call fatigue from alert spam.

### Required Fix
- Configure `alertmanager.yml` with routing rules: route `critical` alerts to `#pagerduty`, `warning` to `#monitoring`, `info` to `#general`.
- Implement inhibition rules: suppress `recovering` alerts when `firing` alert of same type exists for 15 minutes.
- Add `resolved` alerts automatically posted to `#general` with `Alert resolved` marker.
- Configure silence auto-expiry: 24h for transient alerts, 7d for security-related silences.
- Emit `AlertmanagerConfigured` event with `routing_rules`, `inhibition_rules` for audit.

### Reference
Prometheus Alertmanager Configuration Guide.

---

## Issue #303: [INFRA] Terraform State Remote Backend with Locking

**Labels:** `infrastructure, terraform, production-critical`

### Description
Terraform state stored locally on developer workstates. No remote backend with locking, causing state corruption when multiple developers run `terraform apply` simultaneously.

### Location
`infra/terraform/`:
```hcl
# backend "local" configured - no remote state
terraform {
  backend "local"
}
```
```

### Impact
State corruption: concurrent `apply` operations overwrite each other's changes. Lost infrastructure changes. Difficult merge conflicts in `.tfstate` file.

### Required Fix
- Migrate to remote backend: `backend "s3"` with `bucket = "soroban-playground-terraform-state"`, `key = "production/state.tfstate"`, `region = "us-east-1"`.
- Enable `dynamodb_table = "soroban-tf-locks"` for state locking with conditional writes.
- Enable `encrypt = true` with KMS key for at-rest encryption.
- Add `region` configuration and `skip_region_validation = false`.
- Add `access_logs` bucket for audit trail of all state operations.
- Emit `TerraformStateMigrated` event with `backend_type`, `remote_url`, `migration_status` for audit.

### Reference
Terraform Remote Backend Best Practices.

---

## Issue #304: [INFRA] Database Migration Versioning and Rollback Automation

**Labels:** `infrastructure, database, production-critical`

### Description
Database migrations run via `knex migrate:latest` without version tracking and automatic rollback. Production schema changes cannot be safely reverted.

### Location
`backend/`:
```bash
# knex migrate:latest - no version tracking
# No knex migrate:rollback available in CI
```
```

### Impact
Production schema changes cannot be rolled back. Data loss or corruption if migration introduces breaking changes. No audit trail of schema evolution.

### Required Fix
- Implement `knex migrate:make` with named migrations: `20240115_01_add_users_table.js`.
- Implement `knex migrate:rollback` with `step` parameter for partial rollbacks.
- Add migration audit table: `knex_migrations` tracked in version control.
- Implement `productionRollback` workflow: `knex migrate:rollback --target=2024011501` with backup before rollback.
- Add migration approval gate in CI: `migrate:list --pending` requires reviewer sign-off.
- Emit `MigrationExecuted` event with `migration_name`, `direction`, `execution_status` for audit trail.

### Reference
Knex.js Migration Management.

---

## Issue #305: [INFRA] Secrets Management with HashiCorp Vault Integration

**Labels:** `infrastructure, secrets, production-critical`

### Description
Secrets (API keys, database passwords, TLS certificates) stored in `.env` files or source code. No centralized secrets management with rotation.

### Location
`backend/.env.example`:
```env
# .env.example: secrets in plaintext
REDIS_URL="redis://localhost:6379"
JWT_SECRET="super-secret-key-never-commit"
```
```

### Impact
Secret exposure in git history. Compromised credentials lead to full system breach. No rotation mechanism means secrets valid indefinitely.

### Required Fix
- Integrate HashiCorp Vault with Kubernetes sidecar injection for secret distribution.
- Replace all `.env` references with `vault kv get secret/redis-url` at runtime.
- Implement secret rotation: Redis password rotated every 30 days via Vault.
- Add `secrets_scan` pre-commit hook: `detect-secrets` or `git-secrets` to prevent secret committal.
- Emit `SecretRotated` event with `secret_name`, `old_version`, `new_version`, `rotated_by` for audit.

### Reference
HashiCorp Vault Best Practices.

---