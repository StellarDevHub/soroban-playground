# Advanced Issues Batch 7: Frontend Issues (#281 - #300)

## Issue #281: [FRONTEND] Internationalization (i18n) with next-i18next Router

**Labels:** `frontend, i18n, production-critical`

### Description
Frontend has no internationalization support. All text is hardcoded in English. No locale routing, translation files, or date/number formatting across 5+ supported languages.

### Location
`frontend/locales/`:
```javascript
// locales/ directory does not exist
// No next-i18next configuration
```

### Impact
Application cannot serve international users. SEO penalized by search engines for lack of localized content. Compliance with global market requirements impossible.

### Required Fix
- Install `next-i18next` and configure `i18n.json` with locales: `en, es, fr, de, zh`.
- Implement `next-i18next` `domainLocaleDetection` for automatic locale detection from `Accept-Language` header.
- Migrate all hardcoded strings to `t('key')` in `components/` and `src/app/`.
- Implement `next/link` locale prefixing: `/en/page`, `/es/page`.
- Emit `I18nInitialized` event with `locales_loaded`, `missing_keys` for tracking.

### Reference
next-i18next Documentation.

---

## Issue #282: [FRONTEND] GraphQL Error Normalization and Network Error Handling

**Labels:** `frontend, graphql, production-critical`

### Description
GraphQL client lacks normalized error handling. Network errors, GraphQL errors, and validation errors are all treated the same, making it impossible to show specific user-friendly messages.

### Location
`frontend/src/apollo-client.js`:
```javascript
// apollo-client.js:no-error-normalization
client.onError(({ graphQLErrors, networkError }) => {
  // No differentiated error handling
  console.error('GraphQL error', graphQLErrors, networkError);
});
```

### Impact
Users see generic "Something went wrong" messages for all error types: validation errors, authentication errors, server errors. No retry logic for transient failures.

### Required Fix
- Implement error normalization: `graphQLErrors.map(error => ({ message: error.message, code: error.extensions.code }))`.
- Add network error handling with automatic retry: `networkError?.code === 'NETWORK_ERROR'` with exponential backoff.
- Add user-friendly error messages: `ValidationError`, `NotFoundError`, `ForbiddenError`, `ServerError`.
- Add `useQueryErrorBuilder` hook for consistent error display across all components.
- Emit `GraphqlErrorHandled` event with `error_type`, `locations`, `path` for monitoring.

### Reference
Apollo Client Error Handling Guide.

---

## Issue #283: [FRONTEND] Real-time Update Subscription with Apollo WebSockets

**Labels:** `frontend, realtime, production-critical`

### Description
Frontend has no real-time subscription capability. User interface does not update when backend data changes (e.g., new contract deployments, analytics updates, synthetic asset price changes).

### Location
`frontend/src/apollo-client.js`:
```javascript
// No WebSocketSubscriptionClient configured
// No real-time update subscriptions
```

### Impact
Users must manually refresh to see new data. Collaboration features impossible. Data staleness up to 5-minute refresh intervals.

### Required Fix
- Configure `ApolloWebSocketClient` with `uri: 'wss://subgraph.example.com/subgraphs/name/soroban-playground'`.
- Implement `useSubscription` hooks for: `newContractDeployment`, `priceUpdate`, `assetTrade`.
- Add automatic reconnection with exponential backoff: `1s, 2s, 4s, 8s, 16s` max 5 attempts.
- Add `onError` handler with user-friendly message: "Connection lost. Reconnecting..."
- Emit `RealtimeUpdateConnected` event with `subscription_name`, `connected_at` for monitoring.

### Reference
Apollo Client Real-Time Subscriptions Guide.

---

## Issue #284: [FRONTEND] Error Boundary Coverage and Graceful Degradation

**Labels:** `frontend, error-boundaries, production-critical`

### Description
Error boundaries exist only at root level. Component-level errors crash individual widgets without graceful degradation. No fallback UI for failed data fetches.

### Location
`frontend/src/components/`:
```javascript
// No ErrorBoundary components in widget directories
// Uncaught component errors propagate upward
```

### Impact
Single component error (e.g., chart widget, badge display) takes down entire page section. Users lose functionality without alternative view.

### Required Fix
- Implement `ErrorBoundary` component at `component/` level for: charts, data grids, forms, modals.
- Add `componentDidCatch(error, errorInfo)` with `fallbackUI` rendering: "Widget temporarily unavailable. Try again."
- Implement `getDerivedStateFromError` to re-fetch data on error state transition.
- Add `componentStack` logging to error service without exposing sensitive data.
- Target: >= 95% of components have ErrorBoundary coverage.

### Reference
React Error Boundaries Documentation.

---

## Issue #285: [FRONTEND] Lighthouse Performance Score >= 90 on all Pages

**Labels:** `frontend, performance, production-critical`

### Description
Current Lighthouse performance scores average 65/100. Opportunities: Serve images in modern formats, reduce JavaScript execution, remove unused JavaScript, optimize CLS (Cumulative Layout Shift).

### Location
`frontend/lighthouse/`:
```javascript
// lighthouse/ directory does not exist
# No performance budget or monitoring
```

### Impact
Poor Core Web Vitals: LCP > 4s, FID > 100ms, CLS > 0.25. High bounce rates. Negative SEO impact. Higher hosting costs due to inefficient resource loading.

### Required Fix
- Add `lighthouse` npm script: `npm run lighthouse -- --output=json --report-file=lighthouse-report.json`.
- Set performance budget: `maxRequestCount: 50`, `maxTotalBytes: 1MB`, `maxLCP: 2500ms`, `maxCLS: 0.1`.
- Implement all recommendations from Lighthouse report: `image-format`, `text-compression`, `font-display`, `critical-css`.
- Integrate Lighthouse CI (LHCI) into GitHub Actions: fail build if performance score < 90.
- Emit `LighthouseScoreImproved` event with `score`, `opportunities_removed`, `performance_budget_met` for dashboard.

### Reference
Lighthouse Performance Budget Guidelines.

---

## Issue #286: [FRONTEND] Bundle Size Analysis and Regression Detection

**Labels:** `frontend, bundle-analysis, production-critical`

### Description
No bundle size analysis exists. PRs increase bundle size without detection. Total JS size grows 10%+ per release without notice.

### Location
`frontend/package.json`:
```json
"scripts": {
  "build": "next build --webpack",
  // No bundle-analysis script
}
```

### Impact
Bundle size creep: 2MB → 3MB → 4.5MB over 6 releases. TTI degrades. Users on mobile/data-limited plans experience poor performance.

### Required Fix
- Add `build:analyze` script: `npx next-bundle-analyzer`.
- Configure `webpack.BundleAnalyzerPlugin` to generate `report.html` on build.
- Set bundle size regression guard: fail CI if any chunk increases > 5% compared to baseline.
- Add `source-map-explorer` for visualizion of bundle composition.
- Maintain `budget.json` with max sizes: `vendor: 100KB`, `app: 200KB`, `runtime: 50KB`.
- Emit `BundleSizeCheckPassed` event with `total_size`, `regression_detected`, `baseline_version` for CI dashboard.

### Reference
Bundle Size Regression Detection (Webpack Documentation).

---

## Issue #287: [FRONTEND] Accessible Color Contrast Tool and Automated Remediation

**Labels:** `frontend, accessibility, production-critical`

### Description
No tooling exists to detect color contrast violations. Developers manually check contrast, missing ~30% of violations in complex gradients and overlapping elements.

### Location
`frontend/src/components/`:
```javascript
// No contrast-checking tooling
// Colors defined as hex strings without contrast validation
```

### Impact
WCAG AA/AAA violations persist in production. Legal accessibility risk. Users with visual impairments cannot read text or distinguish UI elements.

### Required Fix
- Install `jest-contrast` or `axe-core` for contrast automated testing.
- Add `contrast` npm script: `npx axe-core --url http://localhost:3000 --rules='color-contrast'`.
- Configure ESLint plugin: `eslint-plugin-jsx-a11y` with `color-contrast` rule.
- Auto-fix: replace failing hex colors with WCAG AAA compliant alternatives (`#111827` for text, `#f3f4f6` for background).
- Add `color-contrast-report.json` to CI artifacts with all violations and fixes.
- Emit `ColorContrastRemediated` event with `total_violations`, `auto_fixed`, `manual_review_needed` for tracking.

### Reference
W3C Color Contrast Accessibility Guidelines.

---

## Issue #288: [FRONTEND] SEO Meta Tag Automation and OpenGraph Optimization

**Labels:** `frontend, seo, production-critical`

### Description
Meta tags are hardcoded per page with no automation. OpenGraph and Twitter Card tags missing or duplicated across pages. Social media sharing shows incorrect titles/descriptions/images.

### Location
`frontend/head-tags/`:
```javascript
// head-tags/: No centralized meta tag management
// <title>Soroban Playground</title> on every page without dynamic modification
```

### Impact
Poor SEO rankings. Social media shares show generic titles. Organic traffic reduced by ~20%. Brand consistency lost across campaigns.

### Required Fix
- Install `next-seo` or `react-helmet-async` for dynamic meta tag management.
- Implement `generateMetaTags({ title, description, image, type })` utility used by all pages.
- Add OpenGraph tags: `og:title`, `og:description`, `og:image`, `og:type` dynamically per page.
- Add Twitter Card tags: `twitter:card`, `twitter:title`, `twitter:description`, `twitter:image`.
- Implement `sitemap.xml` generation with `next-sitemap` package, auto-updated on each deployment.
- Emit `SeoMetadataGenerated` event with `page`, `og_title`, `og_description` for SEO monitoring.

### Reference
Next.js SEO Documentation.

---