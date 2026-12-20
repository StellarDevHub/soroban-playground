import { jest } from '@jest/globals';

jest.mock('../src/database/connection.js', () => ({
  __esModule: true,
  getDatabase: jest.fn(),
}));

const { getDatabase } = require('../src/database/connection.js');

// Issue #2360 — HMAC secret rotation (dual-signing grace window), payload
// versioning on DLQ-style manual replay, and event id correlation.
describe('webhookService secret rotation and payload versioning', () => {
  let webhookService;
  let mockDb;

  beforeEach(() => {
    jest.resetModules();
    mockDb = {
      all: jest.fn().mockResolvedValue([]),
      get: jest.fn(),
      run: jest.fn().mockResolvedValue({ changes: 1 }),
    };
    getDatabase.mockReturnValue(mockDb);
    global.fetch = jest.fn();
    webhookService = require('../src/services/webhookService.js');
  });

  afterEach(() => {
    delete global.fetch;
  });

  describe('rotateSubscriptionSecret', () => {
    it('generates a new secret, retires the old one, and stamps secret_rotated_at', async () => {
      mockDb.get
        .mockResolvedValueOnce({ id: 'sub-1', secret: 'old-secret-value' })
        .mockResolvedValueOnce({
          id: 'sub-1',
          secret: 'new-secret-value',
          secret_rotated_at: '2026-12-20T00:00:00.000Z',
        });

      const result = await webhookService.rotateSubscriptionSecret(
        'sub-1',
        'tenant-a'
      );

      expect(result.id).toBe('sub-1');
      expect(result.secret).toBe('new-secret-value');
      expect(result.secretRotatedAt).toBe('2026-12-20T00:00:00.000Z');

      const updateCall = mockDb.run.mock.calls.find((call) =>
        call[0].includes('UPDATE webhook_subscriptions')
      );
      expect(updateCall).toBeTruthy();
      const [, params] = updateCall;
      expect(params[1]).toBe('old-secret-value'); // previous_secret bound param
      expect(params[2]).toBe('sub-1');
      expect(params[3]).toBe('tenant-a');
    });

    it('throws when the subscription does not exist', async () => {
      mockDb.get.mockResolvedValueOnce(undefined);
      await expect(
        webhookService.rotateSubscriptionSecret('missing', 'tenant-a')
      ).rejects.toThrow('not found');
    });
  });

  describe('processPendingDeliveries dual-signing', () => {
    it('includes a previous-secret signature while inside the rotation grace window', async () => {
      const recentRotation = new Date(Date.now() - 60_000).toISOString();
      mockDb.all.mockResolvedValueOnce([
        {
          id: 'delivery-1',
          subscription_id: 'sub-1',
          event_type: 'contract.deployed',
          event_id: 'event-1',
          payload: '{"foo":"bar"}',
          payload_version: 1,
          attempt: 0,
          url: 'https://example.com/hook',
          secret: 'new-secret',
          previous_secret: 'old-secret',
          secret_rotated_at: recentRotation,
          consecutive_failures: 0,
        },
      ]);
      global.fetch.mockResolvedValue({
        status: 200,
        body: { getReader: () => ({ read: async () => ({ done: true }) }) },
      });

      await webhookService.processPendingDeliveries();

      const [, options] = global.fetch.mock.calls[0];
      expect(options.headers['X-Soroban-Signature-Previous']).toMatch(
        /^sha256=[a-f0-9]{64}$/
      );
      expect(options.headers['X-Soroban-Event']).toBe('event-1');
      expect(options.headers['X-Soroban-Payload-Version']).toBe('1');
    });

    it('omits the previous-secret signature once the grace window has elapsed', async () => {
      const staleRotation = new Date(
        Date.now() - 48 * 60 * 60 * 1000
      ).toISOString();
      mockDb.all.mockResolvedValueOnce([
        {
          id: 'delivery-2',
          subscription_id: 'sub-1',
          event_type: 'contract.deployed',
          event_id: 'event-2',
          payload: '{"foo":"bar"}',
          payload_version: 1,
          attempt: 0,
          url: 'https://example.com/hook',
          secret: 'new-secret',
          previous_secret: 'old-secret',
          secret_rotated_at: staleRotation,
          consecutive_failures: 0,
        },
      ]);
      global.fetch.mockResolvedValue({
        status: 200,
        body: { getReader: () => ({ read: async () => ({ done: true }) }) },
      });

      await webhookService.processPendingDeliveries();

      const [, options] = global.fetch.mock.calls[0];
      expect(options.headers['X-Soroban-Signature-Previous']).toBeUndefined();
    });
  });

  describe('replayDelivery payload-version mismatch marking', () => {
    it('marks the replay as stale when the subscriber has moved to a newer payload version', async () => {
      mockDb.get.mockResolvedValueOnce({
        id: 'delivery-3',
        payload: '{"amount":100}',
        attempt: 4,
        event_id: 'event-3',
        payload_version: 1,
        url: 'https://example.com/hook',
        secret: 'sub-secret',
        previous_secret: null,
        secret_rotated_at: null,
        subscriber_payload_version: 2,
        sub_tenant_id: 'tenant-a',
      });
      global.fetch.mockResolvedValue({
        status: 200,
        body: { getReader: () => ({ read: async () => ({ done: true }) }) },
      });

      await webhookService.replayDelivery('delivery-3', 'tenant-a');

      const [, options] = global.fetch.mock.calls[0];
      const sentBody = JSON.parse(options.body.toString('utf8'));
      expect(sentBody.replayedAsOfVersion).toBe(1);
      expect(options.headers['X-Soroban-Payload-Version']).toBe('1');
    });

    it('delivers unchanged when the subscriber is still on the version the payload was rendered at', async () => {
      mockDb.get.mockResolvedValueOnce({
        id: 'delivery-4',
        payload: '{"amount":100}',
        attempt: 0,
        event_id: 'event-4',
        payload_version: 1,
        url: 'https://example.com/hook',
        secret: 'sub-secret',
        previous_secret: null,
        secret_rotated_at: null,
        subscriber_payload_version: 1,
        sub_tenant_id: 'tenant-a',
      });
      global.fetch.mockResolvedValue({
        status: 200,
        body: { getReader: () => ({ read: async () => ({ done: true }) }) },
      });

      await webhookService.replayDelivery('delivery-4', 'tenant-a');

      const [, options] = global.fetch.mock.calls[0];
      const sentBody = JSON.parse(options.body.toString('utf8'));
      expect(sentBody.replayedAsOfVersion).toBeUndefined();
    });
  });
});
