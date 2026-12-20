import { jest } from '@jest/globals';

// Force the in-memory LRU fallback path so these tests never attempt a real
// Redis connection (matches the mocking convention used by
// featureFlags.test.js for the same reason).
jest.mock('../src/services/redisService.js', () => ({
  __esModule: true,
  default: {
    client: null,
    isFallbackMode: true,
  },
}));

const { idempotency } = require('../src/middleware/idempotency.js');

// Issue #2359 — compile/deploy submission routes had zero Idempotency-Key
// handling. This exercises the (previously unwired, fingerprint-less)
// middleware directly against mock req/res objects: replay-returns-stored-
// response, 422 conflict on same-key-different-payload, and exactly-once
// execution under a concurrent retry storm.

function makeRes() {
  const res = {
    statusCode: 200,
    headers: {},
    body: undefined,
    status(code) {
      this.statusCode = code;
      return this;
    },
    json(payload) {
      this.body = payload;
      return this;
    },
    setHeader(name, value) {
      this.headers[name] = value;
    },
    get(name) {
      return this.headers[name];
    },
  };
  return res;
}

function makeReq(overrides = {}) {
  return {
    method: 'POST',
    path: '/api/v1/compile',
    headers: {},
    body: {},
    clientIp: '203.0.113.5',
    ...overrides,
  };
}

async function runMiddleware(mw, req, res) {
  let nextErr;
  let nextCalled = false;
  await mw(req, res, (err) => {
    nextCalled = true;
    nextErr = err;
  });
  return { nextCalled, nextErr };
}

// interceptResponse persists the final record fire-and-forget (it must not
// delay the client response), so tests that write a response and then
// immediately issue a second request need to let that write land first.
async function flushPendingWrites() {
  await new Promise((resolve) => setTimeout(resolve, 0));
  await new Promise((resolve) => setTimeout(resolve, 0));
}

describe('idempotency middleware', () => {
  it('passes through untouched when no Idempotency-Key header is supplied', async () => {
    const mw = idempotency({ requireTenant: false });
    const req = makeReq();
    const res = makeRes();
    const { nextCalled } = await runMiddleware(mw, req, res);
    expect(nextCalled).toBe(true);
  });

  it('replays the stored response for a retried request with the same key and body', async () => {
    const mw = idempotency({ requireTenant: false });
    const key = 'retry-key-1';
    const body = { code: 'contract A', dependencies: {} };

    const req1 = makeReq({ headers: { 'idempotency-key': key }, body });
    const res1 = makeRes();
    const { nextCalled: firstNext } = await runMiddleware(mw, req1, res1);
    expect(firstNext).toBe(true);
    // Handler executes and produces a response, captured by the interceptor.
    res1.json({ success: true, hash: 'abc123' });
    await flushPendingWrites();

    const req2 = makeReq({ headers: { 'idempotency-key': key }, body });
    const res2 = makeRes();
    const { nextCalled: secondNext } = await runMiddleware(mw, req2, res2);

    expect(secondNext).toBe(false);
    expect(res2.statusCode).toBe(200);
    expect(res2.body).toEqual({ success: true, hash: 'abc123' });
    expect(res2.headers['X-Idempotent-Replayed']).toBe('true');
  });

  it('returns 422 when the same key is reused with a different payload', async () => {
    const mw = idempotency({ requireTenant: false });
    const key = 'conflict-key-1';

    const req1 = makeReq({
      headers: { 'idempotency-key': key },
      body: { code: 'contract A' },
    });
    const res1 = makeRes();
    await runMiddleware(mw, req1, res1);
    res1.status(200).json({ success: true });
    await flushPendingWrites();

    const req2 = makeReq({
      headers: { 'idempotency-key': key },
      body: { code: 'contract B — a totally different payload' },
    });
    const res2 = makeRes();
    const { nextCalled } = await runMiddleware(mw, req2, res2);

    expect(nextCalled).toBe(false);
    expect(res2.statusCode).toBe(422);
    expect(res2.body.code).toBe('IDEMPOTENCY_KEY_CONFLICT');
  });

  it('scopes keys per-principal so two different callers never collide', async () => {
    const mw = idempotency({ requireTenant: false });
    const key = 'shared-key';
    const body = { code: 'same body' };

    const reqA = makeReq({
      headers: { 'idempotency-key': key },
      body,
      clientIp: '203.0.113.11',
    });
    const resA = makeRes();
    await runMiddleware(mw, reqA, resA);
    resA.json({ success: true, caller: 'A' });

    const reqB = makeReq({
      headers: { 'idempotency-key': key },
      body,
      clientIp: '203.0.113.22',
    });
    const resB = makeRes();
    const { nextCalled } = await runMiddleware(mw, reqB, resB);

    // Different principal, same key+body: must execute fresh, not replay A's response.
    expect(nextCalled).toBe(true);
  });

  it('runs the handler exactly once under a concurrent retry storm on the same key', async () => {
    const mw = idempotency({ requireTenant: false });
    const key = 'storm-key-1';
    const body = { code: 'retry storm payload' };

    let executions = 0;
    async function simulateRequest() {
      const req = makeReq({ headers: { 'idempotency-key': key }, body });
      const res = makeRes();
      const { nextCalled } = await runMiddleware(mw, req, res);
      if (nextCalled) {
        executions += 1;
        // Simulate the real handler's side effect + response write.
        res.status(200).json({ success: true, executedAt: executions });
      }
      return res;
    }

    const results = await Promise.all([
      simulateRequest(),
      simulateRequest(),
      simulateRequest(),
      simulateRequest(),
      simulateRequest(),
    ]);

    // Exactly one caller actually ran the handler's side effects.
    expect(executions).toBe(1);
    // Every other concurrent caller was rejected as in-flight rather than
    // re-executing — nobody silently re-ran the compile/deploy side effect.
    const statuses = results.map((r) => r.statusCode);
    expect(statuses.filter((s) => s === 200).length).toBe(1);
    expect(statuses.filter((s) => s === 409).length).toBe(4);
  });
});
