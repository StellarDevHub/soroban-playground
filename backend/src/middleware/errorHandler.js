import { alertManager } from '../utils/alerting.js';
// - Standard JSON error format: { message, statusCode, details? }.
// - Route handlers should throw/forward errors and let this middleware format the response.
// - Unknown errors fall back to 500 with a safe default message.
// - Internal 5xx details are always hidden to avoid leaking implementation internals.
// - Async route errors are captured via asyncHandler and forwarded to next(err).

export class HttpError extends Error {
  constructor(statusCode, message, details) {
    super(message);
    this.name = 'HttpError';
    this.statusCode = statusCode;
    // Express convention and many downstream handlers read `err.status`;
    // expose both so a handler picking either one sees the real code.
    this.status = statusCode;
    this.details = details;
  }
}

export function createHttpError(statusCode, message, details) {
  return new HttpError(statusCode, message, details);
}

export class BadRequestError extends HttpError {
  constructor(message = 'Bad Request', details) {
    super(400, message, details);
    this.name = 'BadRequestError';
  }
}

export class UnauthorizedError extends HttpError {
  constructor(message = 'Unauthorized', details) {
    super(401, message, details);
    this.name = 'UnauthorizedError';
  }
}

export class NotFoundError extends HttpError {
  constructor(message = 'Not Found', details) {
    super(404, message, details);
    this.name = 'NotFoundError';
  }
}

export function asyncHandler(handler) {
  return (req, res, next) => {
    Promise.resolve(handler(req, res, next)).catch(next);
  };
}

export function notFoundHandler(req, res, next) {
  next(createHttpError(404, 'Route not found'));
}

export function errorHandler(err, req, res, _next) {
  void _next;

  const rawStatus = Number(err?.statusCode);
  const statusCode =
    Number.isInteger(rawStatus) && rawStatus >= 400 ? rawStatus : 500;
  const isProduction = process.env.NODE_ENV === 'production';
  const isInternalError = statusCode >= 500 && statusCode !== 502;

  // Alert on server errors
  if (isInternalError) {
    alertManager.alert('server_error', {
      statusCode,
      message: err?.message,
      path: req.path,
      method: req.method,
    });
  }

  const payload = {
    message: err?.message || 'Internal server error',
    statusCode,
  };

  if (err?.details !== undefined && !isProduction && !isInternalError) {
    payload.details = err.details;
  }

  if (isInternalError) {
    payload.message = 'Internal server error';
  }

  res.status(statusCode).json(payload);
}
