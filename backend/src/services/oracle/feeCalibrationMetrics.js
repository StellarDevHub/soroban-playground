// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT

import client from 'prom-client';

const registry = new client.Registry();

export const feeCalibrationFactor = new client.Gauge({
  name: 'fee_calibration_factor',
  help: 'Current p95 actual/predicted resource-usage ratio applied as a calibration factor',
  labelNames: ['network', 'tx_class', 'dimension'],
});

export const feeCalibrationErrorRatio = new client.Gauge({
  name: 'fee_calibration_error_ratio',
  help: 'Latest single-sample actual/predicted resource-usage ratio observed',
  labelNames: ['network', 'tx_class', 'dimension'],
});

export const feeCalibrationSamplesTotal = new client.Counter({
  name: 'fee_calibration_samples_total',
  help: 'Total number of predicted-vs-actual resource usage samples recorded',
  labelNames: ['network', 'tx_class'],
});

export const feeCalibrationDriftAlertsTotal = new client.Counter({
  name: 'fee_calibration_drift_alerts_total',
  help: 'Total number of calibration drift alerts fired (|ratio - 1| over tolerance)',
  labelNames: ['network', 'tx_class', 'dimension'],
});

[
  feeCalibrationFactor,
  feeCalibrationErrorRatio,
  feeCalibrationSamplesTotal,
  feeCalibrationDriftAlertsTotal,
].forEach((m) => registry.registerMetric(m));

export const feeCalibrationRegistry = registry;

/**
 * Wire this into `feeEstimator.onCalibrationDrift(recordFeeCalibrationDrift)`
 * (or pass as `options.onCalibrationDrift`) to keep the metrics above current
 * without the estimator itself depending on prom-client.
 */
export function recordFeeCalibrationDrift(drift) {
  const labels = {
    network: drift.network,
    tx_class: drift.txClass,
    dimension: drift.dimension,
  };
  feeCalibrationErrorRatio.set(labels, drift.ratio);
  feeCalibrationFactor.set(labels, drift.calibrationFactor);
  feeCalibrationSamplesTotal.inc({
    network: drift.network,
    tx_class: drift.txClass,
  });
  if (Math.abs(drift.ratio - 1) >= 0.5) {
    feeCalibrationDriftAlertsTotal.inc(labels);
  }
}
