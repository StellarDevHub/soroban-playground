# Advanced Issues Batch 6: Frontend Issues (#261 - #280)

## Issue #261: [FRONTEND] Next.js 16 Route Unification and App Router Migration

**Labels:** `frontend, nextjs, production-critical`

### Description
Frontend consists of disconnected Route-based and App Router configurations. Inconsistent file structures (`pages/` vs `src/app/`) cause build failures, navigation errors, and inconsistent SEO metadata.

### Location
`frontend/`:
```javascript
// pages/index.tsx coexists with src/app/page.tsx
// Dynamic rendering without consistent directory structure
```

### Impact
Build failures due to route conflicts. SEO metadata inconsistent across pages. Developer experience degraded by navigating disconnected router configurations.

### Required Fix
- Migrate all Route-based pages to App Router under `src/app/` directory.
- Unify all dynamic rendering under `export const dynamic = 'force-static'` or `'error'`.
- Add `next.config.js` `experimental.appRouter: true` flag.
- Implement `src/app/layout.tsx` as single root layout replacing `pages/_document.tsx`.
- Emit `RouteUnified` event with `old_path`, `new_path`, `migration_status` for tracking.

### Reference
Next.js 16 App Router Migration Guide.

---

## Issue #262: [FRONTEND] Native Node Regression Suites for SSR Compatibility

**Labels:** `frontend, node, production-critical`

### Description
No native Node.js regression suites exist to verify SSR (Server-Side Rendering) compatibility across Node.js versions. Builds break silently on Node version bumps.

### Location
`frontend/package.json`:
```json
"test:node": "node --experimental-strip-types --test src/__tests__/*/*.node.test.ts"
```

### Impact
SSR breaks on Node.js version upgrades. Customer-facing pages show white screens or hydration mismatches. No automated regression testing catches compatibility issues.

### Required Fix
- Add `__tests__/node/ssr-compatibility.test.ts` with tests for all `src/pages` and `src/app` routes.
- Test each route with `Node versions: 18, 20, 22` using `npx cross-env NODE_VERSION=22 npm run test:node`.
- Capture `console.log`, `window`, `document` polyfills availability.
- Fail build if any route fails on any supported Node version.
- Emit `SsrCompatibilityVerified` event with `node_versions`, `route_status` for dashboard.

### Reference
Node.js Compatibility Matrix for Next.js Applications.

---

## Issue #263: [FRONTEND] Native Node Regression Suites for SSR Compatibility

**Labels:** `frontend, node, production-critical`

### Description
No native Node.js regression suites exist to verify SSR (Server-Side Rendering) compatibility across Node.js versions. Builds break silently on Node version bumps.

### Location
`frontend/package.json`:
```json
"test:node": "node --experimental-strip-types --test src/__tests__/*/*.node.test.ts"
```

### Impact
SSR breaks on Node.js version upgrades. Customer-facing pages show white screens or hydration mismatches. No automated regression testing catches compatibility issues.

### Required Fix
- Add `__tests__/node/ssr-compatibility.test.ts` with tests for all `src/pages` and `src/app` routes.
- Test each route with `Node versions: 18, 20, 22` using `npx cross-env NODE_VERSION=22 npm run test:node`.
- Capture `console.log`, `window`, `document` polyfills availability.
- Fail build if any route fails on any supported Node version.
- Emit `SsrCompatibilityVerified` event with `node_versions`, `route_status` for dashboard.

### Reference
Node.js Compatibility Matrix for Next.js Applications.

---

## Issue #264: [FRONTEND] Next.js Asset Optimization and Critical CSS Extraction

**Labels:** `frontend, performance, production-critical`

### Description
Critical CSS is not extracted. All CSS is inlined in `<head>`, causing render-blocking and LCP (Largest Contentful Paint) delays. No code splitting by route.

### Location
`frontend/next-config.js`:
```javascript
// next-config.js:no-optimization
// const nextConfig = {
//   // No webpack config for critical CSS extraction
// }
```

### Impact
LCP delayed by 2-3 seconds on first paint. Poor Core Web Vitals scores. Higher bounce rates. Negative SEO impact.

### Required Fix
- Install `@next/css` plugin for critical CSS extraction.
- Configure `extractCss: true` in `next-config.js`.
- Implement route-based code splitting: `import()` dynamic imports for non-critical routes.
- Add `webpack` custom config to remove unused CSS via `purgeOptions`.
- Measure Core Web Vitals improvement: target LCP < 2.5s on mobile.

### Reference
Next.js Performance Optimization Guide.

---

## Issue #265: [FRONTEND] WebAssembly Worker Isolation and Error Boundaries

**Labels:** `frontend, wasm, production-critical`

### Description
Wasm workers (`wasmDisassemblyWorker`) lack proper error boundaries. Uncaught Wasm runtime errors crash the entire frontend application.

### Location
`frontend/src/workers/wasmDisassemblyWorker.ts`:
```typescript
// wasmDisassemblyWorker.ts:unhandled-error
;(self as any).onmessage = async (event: any) => {
  // No try/catch around Wasm operations
  const result = await WasmModule.instantiate(imports);
  postMessage(result);
};
```

### Impact
Wasm compilation or runtime errors (out-of-memory, invalid binary) propagate to main thread, destroying application state and requiring full page reload.

### Required Fix
- Implement `try/catch` around Wasm `instantiate` and `compile` operations.
- Post structured error message via `postMessage({ type: 'error', error: error.message })` instead of unhandled throw.
- Add `onerror` global handler on `window` and ` DedicatedWorkerGlobalScope`.
- Implement `fallbackUI` component that displays gracefully when Wasm is unavailable or fails.
- Emit `WasmErrorHandled` event with `error_type`, `binary_hash`, `fallback_used` for monitoring.

### Reference
Web Worker Error Handling Best Practices.

---

## Issue #266: [FRONTEND] Passkey Authentication Integration with WebAuthn

**Labels:** `frontend, auth, production-critical`

### Description
No passkey/WebAuthn authentication support. Users rely solely on password authentication, which is vulnerable to phishing and credential stuffing.

### Location
`frontend/src/lib/wallets/PasskeyAdapter.ts`:
```typescript
// PasskeyAdapter.ts:no-integration
// Passkey support not integrated into login flow
```

### Impact
Users cannot use hardware security keys or device passkeys. Higher account compromise rates via phishing. Poor security posture for financial data.

### Required Fix
- Integrate `@simpleweb/passkey` library for WebAuthn authentication.
- Replace password-only login with passkey-first flow: `navigator.credentials.create({ publicKey: ... })`.
- Add fallback to password authentication for legacy browsers.
- Store passkey credentials in WebAuthn API protected storage, not in Redux/localStorage.
- Emit `PasskeyAuthenticated` event with `user_id`, `credential_id`, `login_method` for audit.

### Reference
WebAuthn Specification + Passkey Industry Standards.

---

## Issue #267: [FRONTEND] WCAG AAA Accessibility Compliance for Critical Paths

**Labels:** `frontend, accessibility, production-critical`

### Description
Frontend accessibility meets only WCAG AA minimums. Critical paths (login, checkout, contract deployment forms) lack WCAG AAA compliance: contrast ratios, focus management, and aria-labels.

### Location
`frontend/src/components/forms/`:
```javascript
// forms/: Missing aria-invalid, aria-describedby, focus-visible outlines
```

### Impact
Users with disabilities cannot complete critical workflows. Legal liability under accessibility regulations (ADA, EAA). Exclusion of ~15% of potential user base.

### Required Fix
- Audit all critical forms against WCAG AAA criteria:
  - Contrast ratio >= 7:1 for normal text, 4.5:1 for large text.
  - Focus visible outline: `outline: 2px solid #3b82f6` on `:focus-visible`.
  - All form fields have associated `<label>` or `aria-label`.
  - `aria-invalid` and `aria-describedby` on error state.
- Remediate all failures with automated `eslint-plugin-jsx-a11y` fixes.
- Implement automated a11y regression testing with `jest-axe` in CI pipeline.
- Target WCAG AAA compliance score >= 90% on Lighthouse accessibility audit.

### Reference
W3C WCAG 2.1 AAA Guidelines.

---

## Issue #268: [FRONTEND] Dynamic Import Code Splitting for Route-Based Loading

**Labels:** `frontend, performance, production-critical`

### Description
All JavaScript is bundled into a single file. No code splitting by route means users download 2MB+ of JS even for simple pages. Time to interactive (TTI) is 8+ seconds on 3G.

### Location
`frontend/next-config.js`:
```javascript
// next-config.js:no-code-splitting
// const nextConfig = {
//   // No dynamic() imports or route-based splitting
// }
```

### Impact
Poor TTI (Time to Interactive). High bounce rates on slow connections. Wasted bandwidth for users visiting only one page.

### Required Fix
- Implement `dynamic()` imports for route components: `const Page = dynamic(() => import('@/pages/dashboard'))`.
- Configure `nextConfig.experimental.outputFileTracing: true` for bundle analysis.
- Implement `webpack` `SplitChunksPlugin` with `chunks: 'all'` and `minSize: 20000`.
- Add ` Bundle Analyzer Plugin` to visualize bundle sizes per route.
- Target: TTI < 3.5s on 3G, total bundle size < 500KB above the fold.

### Reference
Code Splitting Strategies for React Applications.

---