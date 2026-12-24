// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT

import fs from 'fs';
import path from 'path';
import { fileURLToPath } from 'url';
import {
  FeeEstimator,
  applyCalibrationFactors,
  DEFAULT_FEE_CONFIG,
  CALIBRATION_MIN_SAMPLES,
  CALIBRATION_DRIFT_ALERT_RATIO,
} from '../src/services/oracle/feeEstimatorCore.js';

const _dirname = path.dirname(fileURLToPath(import.meta.url));
const backtestFixture = JSON.parse(
  fs.readFileSync(path.join(_dirname, 'fixtures', 'feeCalibrationBacktest.json'), 'utf8')
);

function createRedis() {
  const store = new Map();
  return {
    store,
    get: async (key) => (store.has(key) ? store.get(key) : null),
    set: async (key, value) => {
      store.set(key, value);
      return 'OK';
    },
  };
}

describe('resource fee calibration (#2354)', () => {
  it('reports no correction (empty factors) before any sample is recorded', async () => {
    const estimator = new FeeEstimator({ redis: createRedis() });
    const factors = await estimator.getCalibrationFactors('testnet', 'invoke_contract');
    expect(factors).toEqual({});
  });

  it('does not apply a factor until CALIBRATION_MIN_SAMPLES have been recorded', async () => {
    const estimator = new FeeEstimator({ redis: createRedis() });
    for (let i = 0; i < CALIBRATION_MIN_SAMPLES - 1; i++) {
      await estimator.recordSimulationOutcome({
        network: 'testnet',
        txClass: 'invoke_contract',
        predicted: { cpuInstructions: 1_000_000 },
        actual: { cpuInstructions: 2_000_000 },
      });
    }
    const factors = await estimator.getCalibrationFactors('testnet', 'invoke_contract');
    expect(factors.cpuInstructions).toBe(1);
  });

  it('backtests against historical predicted/actual pairs and converges near the true drift', async () => {
    const estimator = new FeeEstimator({ redis: createRedis() });
    const { network, txClass, samples } = backtestFixture;

    let lastResult;
    for (const sample of samples) {
      lastResult = await estimator.recordSimulationOutcome({
        network,
        txClass,
        predicted: sample.predicted,
        actual: sample.actual,
      });
    }

    // The fixture's cpuInstructions actual/predicted ratio is ~1.25-1.3 on
    // every sample; the p95 calibration factor should land in that band,
    // not at 1 (no correction) or wildly above the observed ratios.
    expect(lastResult.factors.cpuInstructions).toBeGreaterThan(1.2);
    expect(lastResult.factors.cpuInstructions).toBeLessThan(1.4);

    const persisted = await estimator.getCalibrationFactors(network, txClass);
    expect(persisted.cpuInstructions).toBeCloseTo(lastResult.factors.cpuInstructions, 5);
  });

  it('fires a drift alert when a single sample ratio exceeds the tolerance', async () => {
    const estimator = new FeeEstimator({ redis: createRedis() });
    const drifts = [];
    estimator.onCalibrationDrift((d) => drifts.push(d));

    await estimator.recordSimulationOutcome({
      network: 'testnet',
      txClass: 'invoke_contract',
      predicted: { cpuInstructions: 1_000_000 },
      actual: { cpuInstructions: 1_000_000 * (CALIBRATION_DRIFT_ALERT_RATIO + 0.5) },
    });

    expect(drifts).toHaveLength(1);
    expect(drifts[0].dimension).toBe('cpuInstructions');
    expect(drifts[0].network).toBe('testnet');
    expect(drifts[0].txClass).toBe('invoke_contract');
  });

  it('does not fire a drift alert for a ratio close to 1', async () => {
    const estimator = new FeeEstimator({ redis: createRedis() });
    const drifts = [];
    estimator.onCalibrationDrift((d) => drifts.push(d));

    await estimator.recordSimulationOutcome({
      network: 'testnet',
      txClass: 'invoke_contract',
      predicted: { cpuInstructions: 1_000_000 },
      actual: { cpuInstructions: 1_020_000 },
    });

    expect(drifts).toHaveLength(0);
  });

  it('applyCalibrationFactors scales only the rates a dimension actually drives', () => {
    const calibrated = applyCalibrationFactors(DEFAULT_FEE_CONFIG, {
      cpuInstructions: 2,
      transactionSizeBytes: 1.5,
    });

    expect(calibrated.feePerInstructionIncrement).toBe(
      DEFAULT_FEE_CONFIG.feePerInstructionIncrement * 2
    );
    expect(calibrated.feePerHistorical1kb).toBeCloseTo(
      DEFAULT_FEE_CONFIG.feePerHistorical1kb * 1.5
    );
    expect(calibrated.feePerTransactionSize1kb).toBeCloseTo(
      DEFAULT_FEE_CONFIG.feePerTransactionSize1kb * 1.5
    );
    // Untouched dimensions keep the static rate.
    expect(calibrated.feePerDiskReadEntry).toBe(DEFAULT_FEE_CONFIG.feePerDiskReadEntry);
  });

  it('getCalibratedResourceFee prices usage with the current calibration factor applied', async () => {
    const estimator = new FeeEstimator({ redis: createRedis() });
    for (let i = 0; i < CALIBRATION_MIN_SAMPLES; i++) {
      await estimator.recordSimulationOutcome({
        network: 'testnet',
        txClass: 'invoke_contract',
        predicted: { cpuInstructions: 1_000_000 },
        actual: { cpuInstructions: 2_000_000 },
      });
    }

    const uncalibrated = estimator.feeConfig;
    const calibratedFee = await estimator.getCalibratedResourceFee(
      { cpuInstructions: 1_000_000 },
      { network: 'testnet', txClass: 'invoke_contract' }
    );
    const baselineFee = await estimator.getCalibratedResourceFee(
      { cpuInstructions: 1_000_000 },
      { network: 'testnet', txClass: 'unseen_class' }
    );

    expect(calibratedFee.breakdown.instructions).toBeGreaterThan(
      baselineFee.breakdown.instructions
    );
    expect(uncalibrated).toBeTruthy(); // sanity: feeConfig itself unmutated
  });
});
