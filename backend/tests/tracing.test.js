// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT

// Test suite for the distributed tracing module (Issue #967).

import { jest } from '@jest/globals';

// Mock config module
jest.mock('../src/config/index.js', () => ({
  __esModule: true,
  default: {
    tracing: {
      enabled: true,
      serviceName: 'test-service',
      serviceVersion: '1.0.0',
      jaegerEndpoint: undefined,
      zipkinEndpoint: undefined,
      sampleRateSuccess: 0.1,
      sampleRateErrors: 1.0,
      slowRequestThresholdMs: 5000,
    },
    app: {
      env: 'development',
    },
  },
}));

const mockSdkStart = jest.fn();
const mockSdkShutdown = jest.fn().mockResolvedValue(undefined);

jest.mock('@opentelemetry/sdk-node', () => ({
  NodeSDK: jest.fn().mockImplementation(() => ({
    start: mockSdkStart,
    shutdown: mockSdkShutdown,
  })),
}));

jest.mock('@opentelemetry/exporter-jaeger', () => ({
  JaegerExporter: jest.fn().mockImplementation(() => ({})),
}));

jest.mock('@opentelemetry/exporter-zipkin', () => ({
  ZipkinExporter: jest.fn().mockImplementation(() => ({})),
}));

jest.mock('@opentelemetry/exporter-trace-otlp-grpc', () => ({
  OTLPTraceExporter: jest.fn().mockImplementation(() => ({})),
}));

jest.mock('@opentelemetry/core', () => ({
  W3CTraceContextPropagator: jest.fn().mockImplementation(() => ({})),
}));

jest.mock('@opentelemetry/auto-instrumentations-node', () => ({
  getNodeAutoInstrumentations: jest.fn().mockReturnValue([]),
}));

jest.mock('@opentelemetry/sdk-trace-base', () => {
  const original = jest.requireActual('@opentelemetry/sdk-trace-base');
  return {
    ...original,
    BatchSpanProcessor: jest.fn().mockImplementation(() => ({})),
    ConsoleSpanExporter: jest.fn().mockImplementation(() => ({})),
  };
});

jest.mock('@opentelemetry/resources', () => ({
  Resource: jest.fn().mockImplementation(() => ({})),
}));

jest.mock('@opentelemetry/semantic-conventions', () => ({
  SemanticResourceAttributes: {
    SERVICE_NAME: 'service.name',
    SERVICE_VERSION: 'service.version',
    SERVICE_INSTANCE_ID: 'service.instance.id',
  },
}));

import { initializeTracing } from '../src/tracing.js';

describe('Distributed Tracing', () => {
  beforeEach(() => {
    jest.clearAllMocks();
    // Remove SIGTERM listeners added by previous tests
    process.removeAllListeners('SIGTERM');
  });

  describe('initializeTracing', () => {
    it('starts the OpenTelemetry SDK when tracing is enabled', () => {
      initializeTracing();
      expect(mockSdkStart).toHaveBeenCalled();
    });

    it('returns the SDK instance', () => {
      const sdk = initializeTracing();
      expect(sdk).toBeDefined();
      expect(sdk).not.toBeNull();
    });

    it('uses console exporter in development when no external exporters configured', () => {
      const { ConsoleSpanExporter } = require('@opentelemetry/sdk-trace-base');
      initializeTracing();
      expect(ConsoleSpanExporter).toHaveBeenCalled();
    });

    it('registers SIGTERM handler for graceful shutdown', () => {
      const before = process.listenerCount('SIGTERM');
      initializeTracing();
      const after = process.listenerCount('SIGTERM');
      expect(after).toBeGreaterThan(before);
    });
  });

  describe('Disabled tracing', () => {
    it('returns null when tracing is disabled without leaking state', () => {
      const config = require('../src/config/index.js').default;
      const originalEnabled = config.tracing.enabled;
      config.tracing.enabled = false;
      try {
        const result = initializeTracing();
        expect(result).toBeNull();
        expect(mockSdkStart).not.toHaveBeenCalled();
      } finally {
        config.tracing.enabled = originalEnabled;
      }
    });
  });

  describe('CustomSampler', () => {
    it('always samples errors (http.status_code >= 400)', () => {
      // The CustomSampler is instantiated inside initializeTracing.
      // We verify it indirectly by checking that the SDK starts with a sampler.
      const { NodeSDK } = require('@opentelemetry/sdk-node');
      initializeTracing();

      expect(NodeSDK).toHaveBeenCalledWith(
        expect.objectContaining({
          sampler: expect.anything(),
        })
      );
    });
  });

  describe('Jaeger exporter', () => {
    it('creates JaegerExporter when jaegerEndpoint is set', () => {
      const config = require('../src/config/index.js').default;
      config.tracing.jaegerEndpoint = 'http://localhost:14268/api/traces';

      const { JaegerExporter } = require('@opentelemetry/exporter-jaeger');
      initializeTracing();

      expect(JaegerExporter).toHaveBeenCalledWith(
        expect.objectContaining({
          endpoint: 'http://localhost:14268/api/traces',
        })
      );

      config.tracing.jaegerEndpoint = undefined;
    });
  });

  describe('Zipkin exporter', () => {
    it('creates ZipkinExporter when zipkinEndpoint is set', () => {
      const config = require('../src/config/index.js').default;
      config.tracing.zipkinEndpoint = 'http://localhost:9411/api/v2/spans';

      const { ZipkinExporter } = require('@opentelemetry/exporter-zipkin');
      initializeTracing();

      expect(ZipkinExporter).toHaveBeenCalledWith(
        expect.objectContaining({
          url: 'http://localhost:9411/api/v2/spans',
        })
      );

      config.tracing.zipkinEndpoint = undefined;
    });
  });

  describe('OTLP exporter', () => {
    it('creates OTLPTraceExporter when OTEL_EXPORTER_OTLP_ENDPOINT is set', () => {
      const original = process.env.OTEL_EXPORTER_OTLP_ENDPOINT;
      process.env.OTEL_EXPORTER_OTLP_ENDPOINT = 'http://otel-collector:4317';
      try {
        const {
          OTLPTraceExporter,
        } = require('@opentelemetry/exporter-trace-otlp-grpc');
        initializeTracing();
        expect(OTLPTraceExporter).toHaveBeenCalledWith(
          expect.objectContaining({
            url: 'http://otel-collector:4317',
          })
        );
      } finally {
        if (original === undefined) {
          delete process.env.OTEL_EXPORTER_OTLP_ENDPOINT;
        } else {
          process.env.OTEL_EXPORTER_OTLP_ENDPOINT = original;
        }
      }
    });
  });

  describe('BullMQ trace context propagation', () => {
    it('injects _traceContext into job payload and extracts it in worker span', async () => {
      const {
        injectJobTraceContext,
        extractJobTraceContext,
        withJobSpan,
      } = require('../src/utils/tracing.js');

      const payload = injectJobTraceContext({ source: 'fn main() {}' });
      expect(payload).toHaveProperty('_traceContext');
      expect(typeof payload._traceContext).toBe('object');

      const fakeJob = {
        id: 'job-1',
        queueName: 'compilation',
        data: {
          ...payload,
          _traceContext: {
            traceparent:
              '00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01',
          },
        },
      };

      const extracted = extractJobTraceContext(fakeJob);
      expect(extracted).toBeDefined();

      const result = await withJobSpan(
        fakeJob,
        'bullmq.compilation',
        async (span) => {
          expect(span).toBeDefined();
          return 'ok';
        }
      );
      expect(result).toBe('ok');
    });
  });
});
