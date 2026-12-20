// Copyright (c) 2026 StellarDevTools
// SPDX-License-Identifier: MIT

import express from 'express';
import {
  createSubscription,
  rotateSubscriptionSecret,
  listSubscriptions,
  deleteSubscription,
  enqueueEvent,
  listDeliveries,
  verifyInboundSignature,
} from '../services/webhookService.js';
import { asyncHandler, createHttpError } from '../middleware/errorHandler.js';
import { requireTenantContext } from '../middleware/tenantContext.js';

const router = express.Router();

const URL_RE = /^https?:\/\/.+/;

// GET /api/webhooks — list all subscriptions
router.get(
  '/',
  requireTenantContext(),
  asyncHandler(async (req, res) => {
    const subs = await listSubscriptions(req.tenant.id);
    res.json({ success: true, data: subs });
  })
);

// POST /api/webhooks — create a new subscription
router.post(
  '/',
  requireTenantContext(),
  asyncHandler(async (req, res) => {
    const { url, events = [], secret } = req.body ?? {};

    if (!url || !URL_RE.test(url)) {
      throw createHttpError(400, 'url must be a valid http(s) URL');
    }
    if (
      secret !== undefined &&
      (typeof secret !== 'string' || secret.length < 16)
    ) {
      throw createHttpError(
        400,
        'secret must be a string of at least 16 characters'
      );
    }
    if (!Array.isArray(events)) {
      throw createHttpError(
        400,
        'events must be an array of event type strings'
      );
    }

    const sub = await createSubscription({
      tenantId: req.tenant.id,
      url,
      events,
      secret,
    });
    res.status(201).json({ success: true, data: sub });
  })
);

// POST /api/webhooks/verify — verify signature of a webhook payload
router.post(
  '/verify',
  asyncHandler(async (req, res) => {
    const { payload, secret, signature } = req.body ?? {};
    if (!payload || !secret || !signature) {
      throw createHttpError(400, 'payload, secret, and signature are required');
    }
    const payloadStr =
      typeof payload === 'string' ? payload : JSON.stringify(payload);
    const valid = verifyInboundSignature(payloadStr, secret, signature);
    res.json({ success: true, valid });
  })
);

// POST /api/webhooks/:id/rotate-secret — rotate a subscription's HMAC secret
router.post(
  '/:id/rotate-secret',
  requireTenantContext(),
  asyncHandler(async (req, res) => {
    const rotated = await rotateSubscriptionSecret(
      req.params.id,
      req.tenant.id
    );
    res.json({ success: true, data: rotated });
  })
);

// DELETE /api/webhooks/:id — remove a subscription
router.delete(
  '/:id',
  requireTenantContext(),
  asyncHandler(async (req, res) => {
    const removed = await deleteSubscription(req.params.id, req.tenant.id);
    if (!removed) {
      throw createHttpError(
        404,
        `Webhook subscription '${req.params.id}' not found`
      );
    }
    res.json({ success: true, message: 'Subscription deleted' });
  })
);

// POST /api/webhooks/dispatch — manually trigger an event dispatch (useful for testing)
router.post(
  '/dispatch',
  requireTenantContext(),
  asyncHandler(async (req, res) => {
    const { event_type, payload } = req.body ?? {};
    if (!event_type || typeof event_type !== 'string') {
      throw createHttpError(400, 'event_type is required');
    }
    const ids = await enqueueEvent(event_type, payload ?? {}, req.tenant.id);
    res.status(202).json({
      success: true,
      data: { enqueued: ids.length, delivery_ids: ids },
    });
  })
);

// GET /api/webhooks/deliveries — delivery history (optional ?subscription_id=)
router.get(
  '/deliveries',
  requireTenantContext(),
  asyncHandler(async (req, res) => {
    const { subscription_id, limit } = req.query;
    const rows = await listDeliveries(
      req.tenant.id,
      subscription_id || null,
      Math.min(parseInt(limit, 10) || 50, 200)
    );
    res.json({ success: true, data: rows });
  })
);

export default router;
