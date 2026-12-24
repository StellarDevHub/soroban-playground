#!/usr/bin/env node

/**
 * Issue #2361: recompute the audit_log hash chain from stored records and,
 * when hourly anchors exist, verify each anchored window's Merkle root still
 * matches. Exits non-zero (and prints the exact record/anchor where things
 * diverge) on any tamper or deletion, so this can run as a standalone
 * forensic check independent of the application process.
 *
 * Usage:
 *   node scripts/verify-audit-chain.js [--start <ISO date>] [--end <ISO date>]
 *
 * Environment:
 *   Same DATABASE_* / DATABASE_URL variables the app itself uses (see
 *   knexfile.js) — this connects with the configured NODE_ENV environment's
 *   settings (default: development).
 */
import knexLib from 'knex';
import knexfile from '../knexfile.js';
import { AuditService } from '../src/services/auditService.js';

function parseArgs(argv) {
  const options = {};
  for (let i = 0; i < argv.length; i += 1) {
    if (argv[i] === '--start') options.startTime = argv[++i];
    else if (argv[i] === '--end') options.endTime = argv[++i];
  }
  return options;
}

async function main() {
  const { startTime, endTime } = parseArgs(process.argv.slice(2));
  const env = process.env.NODE_ENV || 'development';
  const db = knexLib(knexfile[env]);
  const auditService = new AuditService(db);

  try {
    const chainResult = await auditService.verifyChain({
      startTime,
      endTime,
    });

    if (!chainResult.valid) {
      console.error('AUDIT CHAIN INTEGRITY FAILURE');
      console.error(
        `  Broken at record index ${chainResult.brokenAtIndex} (id=${chainResult.brokenRecordId})`
      );
      console.error(`  Reason: ${chainResult.reason}`);
      process.exitCode = 1;
    } else {
      console.log(
        `Chain OK: ${chainResult.checkedCount} record(s) verified, head hash ${chainResult.headHash}`
      );
    }

    const hasAnchorTable = await db.schema.hasTable(
      auditService.anchorTableName
    );
    if (hasAnchorTable) {
      const anchors = await db(auditService.anchorTableName)
        .select('*')
        .orderBy('hour_start', 'asc');

      let anchorFailures = 0;
      for (const anchor of anchors) {
        const result = await auditService.verifyHourlyAnchor(anchor);
        if (!result.valid) {
          anchorFailures += 1;
          console.error(
            `AUDIT ANCHOR MISMATCH for window ${anchor.hour_start} – ${anchor.hour_end}`
          );
          console.error(
            `  expected root ${result.expectedRoot}, recomputed ${result.recomputedRoot}`
          );
        }
      }
      if (anchorFailures === 0) {
        console.log(`${anchors.length} anchored window(s) verified OK.`);
      } else {
        process.exitCode = 1;
      }
    }
  } finally {
    await db.destroy();
  }
}

main().catch((err) => {
  console.error('verify-audit-chain failed:', err);
  process.exitCode = 1;
});
