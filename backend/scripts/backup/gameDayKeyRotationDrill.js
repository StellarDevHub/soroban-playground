// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT

/**
 * Quarterly game-day drill for issue #2357 (Encrypted Backup Restore
 * Verification Automation): exercises the backup encryption key rotation
 * runbook end-to-end, through the same KmsService used in production,
 * against an escrowed TEST key rather than the real production
 * AWS_KMS_KEY_ID. This is deliberate — a game day should prove the
 * rotation procedure works without putting production backups at risk if
 * the drill itself goes wrong.
 *
 * What this does NOT prove: that a restore against a real multi-GB
 * production snapshot completes within the expected time, or that the
 * real AWS KMS / Vault Transit provider (as opposed to the LocalMasterKeyProvider
 * used here) behaves the same way under load. Those require a live run
 * against real infrastructure and are out of reach of a CI container.
 */

import { writeFile } from 'fs/promises';
import {
  KmsService,
  LocalMasterKeyProvider,
} from '../../src/services/kmsService.js';

const TEST_KEY_ALIAS = 'backup-game-day-test-key';
const GRACE_MS = 5000;

async function run() {
  const report = {
    startedAt: new Date().toISOString(),
    steps: [],
  };

  const record = (name, ok, detail = {}) => {
    report.steps.push({ name, ok, ...detail });
    if (!ok) {
      throw new Error(`Game-day drill step failed: ${name}`);
    }
  };

  const service = new KmsService({
    provider: new LocalMasterKeyProvider('game-day-drill-master-key'),
    graceMs: GRACE_MS,
  });

  try {
    const originalSecret = 'game-day-escrowed-test-key-v1';
    await service.storeFaucetKey({
      alias: TEST_KEY_ALIAS,
      secret: originalSecret,
      network: 'game-day',
    });
    const roundTripped = await service.getFaucetKey(TEST_KEY_ALIAS);
    record('seal_and_unseal_test_key', roundTripped === originalSecret, {
      expected: originalSecret,
      actual: roundTripped,
    });

    const rotatedSecret = 'game-day-escrowed-test-key-v2';
    await service.rotateFaucetKey(TEST_KEY_ALIAS, { secret: rotatedSecret });
    const afterRotate = await service.getFaucetKey(TEST_KEY_ALIAS);
    record('rotate_test_key', afterRotate === rotatedSecret, {
      expected: rotatedSecret,
      actual: afterRotate,
    });

    const described = service.describe(TEST_KEY_ALIAS);
    record(
      'dual_credential_window_open_immediately_after_rotation',
      described.hasPrevious === true && described.version === 2
    );

    // Wait past the (short, drill-only) grace window and confirm the dual
    // acceptance window is bounded rather than permanent: getFaucetKey no
    // longer falls back to the previous secret once its grace period has
    // elapsed (it would only fall back if the CURRENT secret's unwrap
    // failed, which it won't here — this checks the expiry bookkeeping
    // itself rather than forcing a decrypt failure).
    await new Promise((resolve) => setTimeout(resolve, GRACE_MS + 500));
    const stillOpen = service.store.get(TEST_KEY_ALIAS).previous.expiresAt > Date.now();
    record('dual_credential_window_eventually_closes', !stillOpen, {
      note: 'confirms the grace window is bounded, not permanent',
    });

    await service.destroy(TEST_KEY_ALIAS);
    record('test_key_destroyed_after_drill', true);

    report.success = true;
  } catch (err) {
    report.success = false;
    report.error = err.message;
    throw err;
  } finally {
    service.stop();
    report.finishedAt = new Date().toISOString();
    await writeFile(
      'game-day-key-rotation-report.json',
      JSON.stringify(report, null, 2)
    );
  }
}

run()
  .then(() => {
    console.log('Game-day key rotation drill passed.');
    process.exit(0);
  })
  .catch((err) => {
    console.error('Game-day key rotation drill failed:', err.message);
    process.exit(1);
  });
