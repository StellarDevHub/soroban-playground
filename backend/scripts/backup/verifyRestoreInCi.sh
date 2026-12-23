#!/usr/bin/env bash
set -euo pipefail

: "${BACKUP_S3_BUCKET:?BACKUP_S3_BUCKET must be set}"
: "${BACKUP_KMS_PROVIDER:?BACKUP_KMS_PROVIDER must be set}"
: "${AWS_KMS_KEY_ID:?AWS_KMS_KEY_ID must be set}"

prefix="${BACKUP_S3_PREFIX:-sqlite-backups/}"
workdir="$(mktemp -d)"

on_failure() {
  local exitCode=$?
  local promFile="${PROM_TEXTFILE_OUTPUT:-./backup_restore_verification.prom}"
  {
    echo "# HELP backup_restore_verification_status 1 if the most recent scheduled restore verification passed, 0 if it failed"
    echo "# TYPE backup_restore_verification_status gauge"
    echo "backup_restore_verification_status 0"
  } > "$promFile" 2>/dev/null || true
  if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
    {
      echo "### Encrypted backup restore verification — FAILED"
      echo
      echo "Restore verification failed with exit code ${exitCode}. See job logs above."
    } >> "$GITHUB_STEP_SUMMARY" 2>/dev/null || true
  fi
  rm -rf "$workdir"
}
trap 'on_failure' ERR
trap 'rm -rf "$workdir"' EXIT

listing="$(aws s3api list-objects-v2 \
  --bucket "$BACKUP_S3_BUCKET" \
  --prefix "$prefix" \
  --query "sort_by(Contents[?ends_with(Key, '.tar.gz.enc')], &LastModified)[-1]" \
  --output json)"

key="$(echo "$listing" | node -e 'const d=JSON.parse(require("fs").readFileSync(0,"utf8"));process.stdout.write(d && d.Key ? d.Key : "")')"
lastModified="$(echo "$listing" | node -e 'const d=JSON.parse(require("fs").readFileSync(0,"utf8"));process.stdout.write(d && d.LastModified ? d.LastModified : "")')"

if [ -z "$key" ]; then
  echo "No encrypted SQLite backup found under s3://$BACKUP_S3_BUCKET/$prefix" >&2
  exit 1
fi

restoreStartedEpoch="$(date -u +%s)"

aws s3 cp "s3://$BACKUP_S3_BUCKET/$key" "$workdir/backup.tar.gz.enc"
node src/services/backupService.js restore \
  --source "$workdir/backup.tar.gz.enc" \
  --destination "$workdir/restored"

snapshot="$(find "$workdir/restored" -type f -name '*.sqlite' -print -quit)"
if [ -z "$snapshot" ]; then
  echo "Restored archive did not contain a SQLite snapshot" >&2
  exit 1
fi

metricsFile="${RESTORE_METRICS_OUTPUT:-./restore-verification.json}"
node scripts/backup/verifySqliteIntegrity.js "$snapshot" "$metricsFile"
restoreFinishedEpoch="$(date -u +%s)"

restoreDurationSeconds=$(( restoreFinishedEpoch - restoreStartedEpoch ))
backupEpoch="$(date -u -d "$lastModified" +%s 2>/dev/null || date -u -j -f '%Y-%m-%dT%H:%M:%S' "${lastModified%%+*}" +%s 2>/dev/null || echo "")"
if [ -n "$backupEpoch" ]; then
  rpoSeconds=$(( restoreFinishedEpoch - backupEpoch ))
else
  rpoSeconds=""
fi

# Prometheus textfile-collector exposition format, so a node_exporter
# textfile collector or a pushgateway sidecar can pick this run up without
# this CI job needing direct network access to a live Pushgateway.
promFile="${PROM_TEXTFILE_OUTPUT:-./backup_restore_verification.prom}"
{
  echo "# HELP backup_restore_duration_seconds Duration of the most recent encrypted backup restore verification"
  echo "# TYPE backup_restore_duration_seconds gauge"
  echo "backup_restore_duration_seconds ${restoreDurationSeconds}"
  if [ -n "$rpoSeconds" ]; then
    echo "# HELP backup_restore_rpo_seconds Age of the backup snapshot that was restore-verified, in seconds"
    echo "# TYPE backup_restore_rpo_seconds gauge"
    echo "backup_restore_rpo_seconds ${rpoSeconds}"
  fi
  echo "# HELP backup_restore_verification_status 1 if the most recent scheduled restore verification passed, 0 if it failed"
  echo "# TYPE backup_restore_verification_status gauge"
  echo "backup_restore_verification_status 1"
} > "$promFile"

if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  {
    echo "### Encrypted backup restore verification"
    echo
    echo "| Metric | Value |"
    echo "|---|---|"
    echo "| Backup restored | \`$key\` |"
    echo "| Backup age (RPO) | ${rpoSeconds:-unknown} s |"
    echo "| Restore+verify duration | ${restoreDurationSeconds} s |"
    echo "| SQLite integrity_check | ok |"
  } >> "$GITHUB_STEP_SUMMARY"
fi

echo "Restore verification metrics written to $metricsFile and $promFile"
