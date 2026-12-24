import { createRequire } from 'module';
import { NodeSDK } from '@opentelemetry/sdk-node';
import { ZipkinExporter } from '@opentelemetry/exporter-zipkin';
import { OTLPTraceExporter } from '@opentelemetry/exporter-trace-otlp-grpc';
import { propagation } from '@opentelemetry/api';
import { W3CTraceContextPropagator } from '@opentelemetry/core';

import { getNodeAutoInstrumentations } from '@opentelemetry/auto-instrumentations-node';
import { BatchSpanProcessor } from '@opentelemetry/sdk-trace-base';
import {
  ParentBasedSampler,
  TraceIdRatioBasedSampler,
  AlwaysOnSampler,
} from '@opentelemetry/sdk-trace-base';
import resourcesPkg from '@opentelemetry/resources';

const Resource =
  resourcesPkg?.Resource ||
  resourcesPkg?.default?.Resource ||
  resourcesPkg?.default ||
  resourcesPkg;

import { SemanticResourceAttributes } from '@opentelemetry/semantic-conventions';
import { ConsoleSpanExporter } from '@opentelemetry/sdk-trace-base';
import config from './config/index.js';

// Custom sampler for the requirements:
// - 100% errors
// - 10% success
// - 100% slow requests (>5s)
class CustomSampler {
  constructor() {
    this.successSampler = new TraceIdRatioBasedSampler(
      config.tracing.sampleRateSuccess
    ); // Configurable success rate
    this.alwaysOnSampler = new AlwaysOnSampler(); // 100% errors and slow
  }

  shouldSample(context, traceId, spanName, spanKind, attributes, links) {
    // Always sample errors and slow requests
    if (
      attributes?.['http.status_code'] >= 400 ||
      attributes?.['http.duration_ms'] > config.tracing.slowRequestThresholdMs
    ) {
      return this.alwaysOnSampler.shouldSample(
        context,
        traceId,
        spanName,
        spanKind,
        attributes,
        links
      );
    }
    // Configurable rate for success
    return this.successSampler.shouldSample(
      context,
      traceId,
      spanName,
      spanKind,
      attributes,
      links
    );
  }
}

// Initialize tracing
export function initializeTracing() {
  if (!config.tracing.enabled) {
    console.log('OpenTelemetry tracing disabled');
    return null;
  }

  // Register W3C Trace Context propagator globally for HTTP, gRPC, and BullMQ propagation
  propagation.setGlobalPropagator(new W3CTraceContextPropagator());

  const resourceAttrs = {
    [SemanticResourceAttributes?.SERVICE_NAME || 'service.name']:
      config.tracing.serviceName,
    [SemanticResourceAttributes?.SERVICE_VERSION || 'service.version']:
      config.tracing.serviceVersion,
    [SemanticResourceAttributes?.SERVICE_INSTANCE_ID || 'service.instance.id']:
      process.pid.toString(),
  };

  const createResource = (attrs) => {
    if (typeof resourcesPkg.resourceFromAttributes === 'function') {
      return resourcesPkg.resourceFromAttributes(attrs);
    }
    if (typeof resourcesPkg.default?.resourceFromAttributes === 'function') {
      return resourcesPkg.default.resourceFromAttributes(attrs);
    }
    if (typeof Resource === 'function') {
      try {
        return new Resource(attrs);
      } catch {}
    }
    return attrs;
  };

  const resource = createResource(resourceAttrs);

  const exporters = [];

  // OTLP gRPC exporter (environment-driven)
  const otlpEndpoint =
    config.tracing.otlpEndpoint || process.env.OTEL_EXPORTER_OTLP_ENDPOINT;
  if (otlpEndpoint) {
    try {
      const otlpExporter = new OTLPTraceExporter({
        url: otlpEndpoint,
      });
      exporters.push(otlpExporter);
    } catch (err) {
      console.warn('Failed to initialize OTLPTraceExporter:', err.message);
    }
  }

  // Jaeger exporter (environment-driven)
  const jaegerEndpoint =
    config.tracing.jaegerEndpoint || process.env.JAEGER_ENDPOINT;
  if (jaegerEndpoint) {
    try {
      const require = createRequire(import.meta.url);
      const { JaegerExporter } = require('@opentelemetry/exporter-jaeger');
      const jaegerExporter = new JaegerExporter({
        endpoint: jaegerEndpoint,
        username: process.env.JAEGER_USER,
        password: process.env.JAEGER_PASSWORD,
      });
      exporters.push(jaegerExporter);
    } catch (err) {
      console.warn('Failed to initialize JaegerExporter:', err.message);
    }
  }

  // Zipkin exporter (environment-driven)
  const zipkinEndpoint =
    config.tracing.zipkinEndpoint || process.env.ZIPKIN_ENDPOINT;
  if (zipkinEndpoint) {
    const zipkinExporter = new ZipkinExporter({
      url: zipkinEndpoint,
    });
    exporters.push(zipkinExporter);
  }

  // If no exporters configured, use console for development
  if (exporters.length === 0 && config.app.env === 'development') {
    exporters.push(new ConsoleSpanExporter());
  }

  const spanProcessors = exporters.map(
    (exporter) => new BatchSpanProcessor(exporter)
  );

  const sdk = new NodeSDK({
    resource,
    spanProcessors,
    instrumentations: [
      getNodeAutoInstrumentations({
        // Disable some auto-instrumentations that might be noisy
        '@opentelemetry/instrumentation-fs': {
          enabled: false, // Too noisy for file operations
        },
        '@opentelemetry/instrumentation-net': {
          enabled: false,
        },
        '@opentelemetry/instrumentation-dns': {
          enabled: false,
        },
        '@opentelemetry/instrumentation-http': {
          enabled: true,
        },
        '@opentelemetry/instrumentation-express': {
          enabled: true,
        },
        '@opentelemetry/instrumentation-ioredis': {
          enabled: true,
        },
        '@opentelemetry/instrumentation-grpc': {
          enabled: true,
        },
      }),
    ],
    sampler: new ParentBasedSampler({
      root: new CustomSampler(),
    }),
  });

  // Start the SDK
  sdk.start();

  console.log(
    'OpenTelemetry tracing initialized with exporters:',
    exporters.map((e) => e.constructor.name)
  );

  // Graceful shutdown
  process.on('SIGTERM', () => {
    sdk
      .shutdown()
      .then(() => {
        console.log('OpenTelemetry tracing shut down');
        process.exit(0);
      })
      .catch((error) => {
        console.error('Error shutting down tracing', error);
        process.exit(1);
      });
  });

  return sdk;
}
