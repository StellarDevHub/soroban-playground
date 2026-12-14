# Advanced Issues Batch 10: Mixed Issues (#341 - #350) + Completion

## Issue #341: [DEVOPS] CloudWatch Monitoring and Alarms for AWS Infrastructure

**Labels:** `devops, monitoring, production-critical`

### Description
No CloudWatch alarms or dashboards exist for AWS infrastructure (RDS, EC2, ALB, S3). Operations team monitors via Cloud console manual checking. No automated alerts on SLA violations.

### Location
`infra/monitoring/`:
```bash
# No CloudWatch alarm configurations
# No CloudWatch dashboard for Soroban Playground infrastructure
```
```

### Impact
No automated alerting on: RDS storage pressure, EC2 CPU saturation, ALB 5xx error rate, S3 bucket size. Incidents detected only via customer complaints or manual checking.

### Required Fix
- Create CloudWatch Alarms: `RDSDiskPressure` (>80%), `EC2CPUSaturation` (>80%), `ALB5XXErrorRate` (>1% over 5min), `S3BucketSize` (>90% of quota).
- Configure SNS topic `soroban-playground-alerts` with subscriptions: Slack `#ops`, Email `oncall@stellar.dev`, PagerDuty.
- Create CloudWatch Dashboard: `Soroban Playground Infrastructure` with all metric widgets, 1-page overview for on-call.
- Add alarm actions: auto-scaling policy for EC2, RDS storage auto-deprovision, Slack notifications.
- Emit `CloudWatchAlarmsConfigured` event with `alarms_created`, `sns_topics`, `dashboard_url` for audit.

### Reference
AWS CloudWatch Alarms Best Practices.

---

## Issue #342: [DEVOPS] Infrastructure as Code Drift Detection

**Labels:** `devops, iac-drift, production-critical`

### Description
Terraform state diverges from actual infrastructure. Resources manually created in AWS console (SSH keys, security groups, IAM users) not tracked in Terraform state. `terraform plan` shows 50+ resource changes that are actually manual.

### Location
`infra/terraform/`:
```hcl
# No drift detection configured
# terraform plan shows many "unknown changes" from manual operations
```
```

### Impact
Infrastructure asymmetry: production differs from terraform state. `apply` overwrites manual changes. Compliance audit fails. Recovery from disaster takes 3x longer as state must be manually reconciled.

### Required Fix
- Enable `terraform plan -refresh-only` in CI: compare state vs live resources daily.
- Configure `terraform state list` against AWS API to detect drifted resources.
- Implement `terraform destroy` and `terraform apply` with `---lock-timeout 300s` for safe state updates.
- Add `terraform-drift` third-party tool integration: compare state vs live every 24h.
- Send drift detection results to Slack `#infra-alerts` with remediation commands.
- Emit `InfrastructureDriftDetected` event with `drifted_resources`, `detection_time`, `remediation_status` for audit.

### Reference
Terraform Drift Detection and Remediation.

---

## Issue #343: [DEVOPS] Canary Deployments with Istio and Automatic Rollback

**Labels:** `devops, canary, production-critical`

### Description
All deployments are full replacements. No canary deployments to gradually shift traffic from stable to new version. No automatic rollback on failure.

### Location
`deploy_all.sh`:
```bash
# deploy_all.sh:full-deploy-only
# No canary, no automatic rollback
./deploy.sh --environment production --service all
```
```

### Impact
Full deployment failure takes down entire service. No gradual risk mitigation. Rollback takes 20+ minutes (redeploy previous version). Users experience downtime.

### Required Fix
- Implement Istio `VirtualService` with `canary` routing: `5%` new version, `95%` stable initially.
- Configure `DestinationRule` with `trafficPercent` increment: increase by 10% every 5 minutes if no errors.
- Add automatic rollback: if `error_rate > 2%` over 5 minutes, shift traffic back to `95%` stable.
- Canary analysis metrics: `request_count`, `error_count`, `duration_p50`, `duration_p95`, `fault_rate`.
- Emit `CanaryDeployStarted` event with `service`, `new_version`, `traffic_percent`, `canary_duration` for dashboard.

### Reference
Istio Canary Deployments Guide.

---

## Issue #344: [DEVOPS] ChatOps Integration with Slack for On-Call Alerts

**Labels:** `devops, chatops, production-critical`

### Description
No ChatOps integration. On-call engineers receive PagerDuty alerts but cannot investigate or remediate from Slack. No `/ping`, `/deploy`, `/rollback` commands.

### Location
`.github/workflows/`:
```yaml
# No Slack integration for incident commands
# No on-call Slack bot responses
```
```

### Impact
On-call engineers cannot respond to incidents from Slack. Must switch to PagerDuty web UI, increasing MTTR (Mean Time to Resolution) by ~40%.

### Required Fix
- Integrate Slack Bot with PagerDuty: `/incident` command opens incident in PagerDuty from Slack.
- Add `/deploy` command: trigger production deployment from Slack (with approval workflow).
- Add `/rollback` command: roll last deployment with confirmation.
- Add `/status` command: show current system health metrics from Prometheus/Grafana.
- Add interactive `runbook` posting in Slack when incident opened, with steps from internal wiki.
- Emit `ChatOpsCommandExecuted` event with `command`, `user`, `channel`, `execution_status` for audit.

### Reference
ChatOps Best Practices (Slack Engineering).

---

## Issue #345: [DEVOPS] Automated Chaos Engineering Experiments

**Labels:** `devops, chaos-engineering, production-critical`

### Description
No chaos engineering experiments performed. System resilience to failure (node loss, network partition, latency) untested. "It works on my machine" assumption unverified.

### Location
`/`:
```bash
# No chaos experiments defined
# No resilience testing framework
```
```

### Impact
Unknown failure modes. Single point of failures unidentified. Recovery procedures untested. Potential for extended outage when failure occurs.

### Required Fix
- Introdutain LitmusChaos or Gremlin for chaos experiments.
- Schedule monthly experiments: `node-loss`, `network-latency 200ms`, `disk-fill 95%`, `redis-master-shutdown`.
- Define `Experiment` CRD with `hypothesis`, `steady_state_hypothesis`, `success_criteria`.
- Automate rollback after 10 minutes if success criteria not met.
- Add chaos experiment results to `post-mortem` wiki page.
- Emit `ChaosExperimentRan` event with `experiment_name`, `hypothesis`, `passed`, `duration` for tracking.

### Reference
Chaos Engineering Principles (LitmusChaos).

---

## Issue #346: [DEVOPS] Blue-Green Deployment Strategy with DNS Switching

**Labels:** `devops, blue-green, production-critical`

### Description
Deployments use single environment. No blue-green strategy. Zero-downtime deployments not possible. Users experience downtime during each release.

### Location
`deploy_all.sh`:
```bash
# deploy_all.sh:single-environment
# No blue-green, no DNS switching
```
```

### Impact
Each deployment causes ~5 minutes of downtime. Users cannot access application during release window. Rollback requires redeploying previous version, same downtime.

### Required Fix
- Deploy "blue" and "green" environments in Kubernetes: `deployment/blue`, `deployment/green`.
- Configure `Ingress` with `switch` annotation: `nginx.ingress.kubernetes.io/canary-weight: "0"` initially.
- Shift traffic: `0%` → `5%` → `20%` → `50%` → `100%` over 20 minutes if health checks pass.
- On failure: immediate switch back to `0%` blue traffic.
- Emit `BlueGreenDeployStarted` event with `service`, `blue_version`, `green_version`, `traffic_percent` for dashboard.

### Reference
Kubernetes Blue-Green Deployments.

---

## Issue #347: [DEVOPS] Infrastructure Cost Monitoring and Budget Alerts

**Labels:** `devops, cost-monitoring, production-critical`

### Description
No cloud cost monitoring. Monthly AWS bill surprises: costs grow 20% month-over-month without visibility into which services drive costs.

### Location
`/`:
```bash
# No cost exploration, no budget alerts
# Monthly AWS bill > expected by 20%+ with no breakdown
```
```

### Impact
Budget overruns uncaught. No visibility into cost per feature, per environment. Difficulty justifying infrastructure expenses.

### Required Fix
- Configure AWS Budgets with alerts at `80%`, `100%`, `120%` of monthly budget `$5,000/month`.
- Add Cost Explorer queries: cost by service (EC2, RDS, S3, DataTransfer), cost by tag (environment, project).
- Set up daily cost email to `finance@stellar.dev` with breakdown and variance from budget.
- Implement cost allocation tags: `Environment=Production`, `Project=SorobanPlayground`, `Owner=platform-team`.
- Emit `CostBudgetAlert` event with `budget_name`, `percentage_used`, `action` for finance team.

### Reference
AWS Budgets User Guide.

---