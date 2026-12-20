import {
  trace,
  context,
  propagation,
  SpanKind,
  SpanStatusCode,
} from '@opentelemetry/api';
import config from '../config/index.js';

const tracer = trace.getTracer(
  config.tracing.serviceName,
  config.tracing.serviceVersion
);

// Helper to create a span with common attributes
export function createSpan(name, attributes = {}, kind = SpanKind.INTERNAL) {
  const span = tracer.startSpan(name, { kind });
  if (attributes) {
    span.setAttributes(attributes);
  }
  return span;
}

// Helper to wrap a function with a span
export function withSpan(name, fn, attributes = {}, kind = SpanKind.INTERNAL) {
  return async (...args) => {
    const span = createSpan(name, attributes, kind);
    try {
      const result = await fn(...args);
      span.setStatus({ code: SpanStatusCode.OK });
      return result;
    } catch (error) {
      span.setStatus({ code: SpanStatusCode.ERROR, message: error.message });
      span.recordException(error);
      throw error;
    } finally {
      span.end();
    }
  };
}

// Helper to add span events
export function addSpanEvent(span, name, attributes = {}) {
  span.addEvent(name, attributes);
}

// Helper to set span attributes
export function setSpanAttributes(span, attributes) {
  span.setAttributes(attributes);
}

// Get current span
export function getCurrentSpan() {
  return trace.getActiveSpan();
}

// Extract trace ID from current span
export function getTraceId() {
  const span = getCurrentSpan();
  return span ? span.spanContext().traceId : undefined;
}

// Inject trace context into environment for subprocess
export function injectTraceContext(env = {}) {
  const span = getCurrentSpan();
  if (span) {
    const spanCtx = span.spanContext();
    return {
      ...env,
      OTEL_TRACE_ID: spanCtx.traceId,
      OTEL_SPAN_ID: spanCtx.spanId,
      OTEL_TRACE_FLAGS: spanCtx.traceFlags.toString(),
    };
  }
  return env;
}

/**
 * Inject active OpenTelemetry W3C trace context into a BullMQ job payload
 * under `data._traceContext` so workers can continue the distributed trace.
 */
export function injectJobTraceContext(data) {
  if (!data || typeof data !== 'object' || Array.isArray(data)) {
    return data;
  }
  const carrier = {};
  propagation.inject(context.active(), carrier);
  if (Object.keys(carrier).length === 0) {
    const span = trace.getActiveSpan();
    if (span) {
      const { traceId, spanId, traceFlags } = span.spanContext();
      carrier.traceparent = `00-${traceId}-${spanId}-${traceFlags
        .toString(16)
        .padStart(2, '0')}`;
    }
  }
  return {
    ...data,
    _traceContext: carrier,
  };
}

/**
 * Extract parent OpenTelemetry context from a BullMQ job's `job.data._traceContext`.
 */
export function extractJobTraceContext(job) {
  const carrier = job?.data?._traceContext;
  if (!carrier || typeof carrier !== 'object') {
    return context.active();
  }
  return propagation.extract(context.active(), carrier);
}

/**
 * Execute a BullMQ worker processor inside a child span linked to the
 * producer's W3C trace context carried in `job.data._traceContext`.
 */
export async function withJobSpan(job, spanName, fn, attributes = {}) {
  const parentCtx = extractJobTraceContext(job);
  const span = tracer.startSpan(
    spanName,
    {
      kind: SpanKind.CONSUMER,
      attributes: {
        'messaging.system': 'bullmq',
        'messaging.message.id': job?.id != null ? String(job.id) : '',
        'messaging.destination.name': job?.queueName || spanName,
        ...attributes,
      },
    },
    parentCtx
  );
  const activeCtx = trace.setSpan(parentCtx, span);
  return context.with(activeCtx, async () => {
    try {
      const result = await fn(span);
      span.setStatus({ code: SpanStatusCode.OK });
      return result;
    } catch (error) {
      span.setStatus({
        code: SpanStatusCode.ERROR,
        message: error?.message || String(error),
      });
      span.recordException(error);
      throw error;
    } finally {
      span.end();
    }
  });
}
