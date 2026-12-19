/**
 * Tests for WebSocket slow-consumer backpressure and per-connection memory
 * budgets (#2349).
 */
import { jest } from '@jest/globals';

let connectionHandler = null;
const wssHandlers = {};

jest.mock('ws', () => ({
  __esModule: true,
  WebSocketServer: jest.fn(() => ({
    on: jest.fn((event, handler) => {
      wssHandlers[event] = handler;
      if (event === 'connection') connectionHandler = handler;
    }),
  })),
}));

jest.mock('../src/utils/tracing.js', () => ({
  __esModule: true,
  createSpan: jest.fn(() => ({ end: jest.fn() })),
  setSpanAttributes: jest.fn(),
  addSpanEvent: jest.fn(),
  getTraceId: jest.fn(),
}));

jest.mock('../src/utils/alerting.js', () => ({
  __esModule: true,
  alertManager: { alert: jest.fn() },
}));

jest.mock('../src/config/index.js', () => ({
  __esModule: true,
  default: {
    rateLimit: {
      global: { max: 100, windowMs: 60000 },
      compile: { max: 10, windowMs: 60000 },
    },
    tracing: { serviceName: 'test', serviceVersion: '0.0.0', enabled: false },
    compile: { timeoutMs: 30000 },
  },
}));

jest.mock('../src/services/invokeService.js', () => {
  const { EventEmitter } = require('events');
  return { __esModule: true, invokeProgressBus: new EventEmitter() };
});
jest.mock('../src/services/deployService.js', () => {
  const { EventEmitter } = require('events');
  return { __esModule: true, deployProgressBus: new EventEmitter() };
});
jest.mock('../src/services/compileService.js', () => {
  const { EventEmitter } = require('events');
  return { __esModule: true, compileProgressBus: new EventEmitter() };
});
jest.mock('../src/services/oracleProofQueueService.js', () => {
  const { EventEmitter } = require('events');
  return { __esModule: true, default: new EventEmitter() };
});
jest.mock('../src/services/oracle/oracleEvents.js', () => ({
  __esModule: true,
  sharedOracleEventBus: { on: jest.fn() },
}));
jest.mock('../src/services/contractEventParser.js', () => ({
  __esModule: true,
  registerHandler: jest.fn(),
  dispatchEvent: jest.fn(),
}));
jest.mock('../src/services/redisService.js', () => ({
  __esModule: true,
  default: { isFallbackMode: true, client: null },
}));

import {
  setupWebsocketServer,
  closeWebsocketServer,
  broadcast,
} from '../src/websocket.js';

function makeSocket(bufferedAmount = 0) {
  const handlers = {};
  return {
    readyState: 1,
    OPEN: 1,
    bufferedAmount,
    send: jest.fn(),
    close: jest.fn(),
    terminate: jest.fn(),
    on: jest.fn((event, fn) => {
      handlers[event] = fn;
    }),
    _handlers: handlers,
  };
}

function makeRequest(url = '/ws', headers = {}) {
  return { url, headers };
}

describe('WebSocket backpressure (#2349)', () => {
  beforeEach(() => {
    jest.useFakeTimers();
    setupWebsocketServer({ on: jest.fn() });
  });

  afterEach(() => {
    closeWebsocketServer();
    jest.useRealTimers();
  });

  it('sends normally to a healthy socket under the soft budget', () => {
    const socket = makeSocket(0);
    connectionHandler(socket, makeRequest());
    socket.send.mockClear();

    broadcast({ type: 'contract-event', foo: 'bar' });

    expect(socket.send).toHaveBeenCalledTimes(1);
    expect(socket.close).not.toHaveBeenCalled();
  });

  it('drops (does not queue) further events of the same topic for a slow socket, and does not affect a healthy socket', () => {
    const slow = makeSocket(300 * 1024); // over the 256 KiB soft budget
    const healthy = makeSocket(0);
    connectionHandler(slow, makeRequest());
    connectionHandler(healthy, makeRequest());
    slow.send.mockClear();
    healthy.send.mockClear();

    broadcast({ type: 'contract-event', seq: 1 });
    broadcast({ type: 'contract-event', seq: 2 });
    broadcast({ type: 'contract-event', seq: 3 });

    // Dropped, not queued: no send() calls accumulate on the slow socket.
    expect(slow.send).not.toHaveBeenCalled();
    expect(slow.close).not.toHaveBeenCalled();
    // The slow socket does not hold up delivery to the healthy one.
    expect(healthy.send).toHaveBeenCalledTimes(3);
  });

  it('evicts a socket that exceeds the hard budget with the backpressure close code', () => {
    const socket = makeSocket(2 * 1024 * 1024); // over the 1 MiB hard budget
    connectionHandler(socket, makeRequest());
    socket.send.mockClear();

    broadcast({ type: 'contract-event', seq: 1 });

    expect(socket.send).not.toHaveBeenCalled();
    expect(socket.close).toHaveBeenCalledWith(
      4008,
      expect.stringContaining('Slow consumer')
    );
  });

  it('sends one coalesced resync marker per topic once a slow socket drains back under budget', () => {
    const socket = makeSocket(300 * 1024);
    connectionHandler(socket, makeRequest());
    socket.send.mockClear();

    broadcast({ type: 'contract-event', seq: 1 });
    broadcast({ type: 'contract-event', seq: 2 });
    broadcast({ type: 'compile-progress', seq: 1 });
    expect(socket.send).not.toHaveBeenCalled();

    // Socket catches up; the next drain tick should flush resync markers.
    socket.bufferedAmount = 0;
    jest.advanceTimersByTime(2_000);

    expect(socket.send).toHaveBeenCalledTimes(2);
    const sentTopics = socket.send.mock.calls
      .map((call) => JSON.parse(call[0]))
      .map((msg) => msg.topic)
      .sort();
    expect(sentTopics).toEqual(['compile-progress', 'contract-event']);
  });

  it('does not re-send resync markers once flushed', () => {
    const socket = makeSocket(300 * 1024);
    connectionHandler(socket, makeRequest());

    broadcast({ type: 'contract-event', seq: 1 });
    socket.bufferedAmount = 0;
    jest.advanceTimersByTime(2_000);
    expect(socket.send).toHaveBeenCalledTimes(1);

    socket.send.mockClear();
    jest.advanceTimersByTime(2_000);
    expect(socket.send).not.toHaveBeenCalled();
  });
});
