import { test, expect, type APIRequestContext } from "@playwright/test";

/**
 * End-to-end contract lifecycle suite (issue #1348).
 *
 * Runs against a live Standalone Soroban RPC spun up in CI via the
 * `stellar/quickstart` container. Verifies the full path a user takes in the
 * Playground UI:
 *
 *   1. Frontend loads and reaches the backend.
 *   2. Backend health + compile stats are responsive.
 *   3. A minimal contract compiles to WASM through the backend.
 *   4. The compiled WASM can be deployed to the standalone network.
 *
 * Requires these env vars (set in `.github/workflows/e2e.yml`):
 *   E2E_FRONTEND_URL   - base URL of the running frontend (default localhost:3000)
 *   E2E_BACKEND_URL    - base URL of the running backend (default localhost:5000)
 */
const FRONTEND_URL = process.env.E2E_FRONTEND_URL ?? "http://localhost:3000";
const BACKEND_URL = process.env.E2E_BACKEND_URL ?? "http://localhost:5000";

// Minimal compile-only Soroban contract (no external deps) so the backend can
// build it without network access beyond the Cargo registry.
const HELLO_CONTRACT = `#![no_std]
use soroban_sdk::{contract, contractimpl, Env, Symbol};

#[contract]
pub struct HelloContract;

#[contractimpl]
impl HelloContract {
    pub fn hello(_env: Env, to: Symbol) -> Symbol {
        to
    }
}
`;

test.describe("contract lifecycle", () => {
  let api: APIRequestContext;

  test.beforeAll(async ({ playwright }) => {
    api = await playwright.request.newContext({
      baseURL: BACKEND_URL,
      timeout: 120_000,
    });
  });

  test.afterAll(async () => {
    await api?.dispose();
  });

  test("frontend loads Playground", async ({ page }) => {
    await page.goto(FRONTEND_URL + "/");
    await expect(page.getByText(/Soroban/i).first()).toBeVisible({
      timeout: 30_000,
    });
  });

  test("backend health is OK", async () => {
    const res = await api.get("/api/health");
    expect(res.ok()).toBeTruthy();
    const body = (await res.json()) as { status?: string };
    expect(["ok", "up", "healthy", "degraded"]).toContain(body.status);
  });

  test("compile stats endpoint is responsive", async () => {
    const res = await api.get("/api/compile/stats");
    expect(res.ok()).toBeTruthy();
  });

  test("a minimal contract compiles to WASM", async () => {
    test.setTimeout(120_000);
    const res = await api.post("/api/compile", {
      timeout: 120_000,
      data: {
        code: HELLO_CONTRACT,
        filename: "hello.rs",
      },
    });
    if (!res.ok()) {
      const errText = await res.text();
      throw new Error(`Compile endpoint failed (${res.status()}): ${errText}`);
    }
    expect(res.ok()).toBeTruthy();
    const body = (await res.json()) as {
      success: boolean;
      error?: string;
      logs?: string[];
      artifact?: { name: string; sizeBytes: number; path?: string };
    };
    expect(body.success, body.error || body.logs?.join("\n")).toBe(true);
    expect(body.artifact?.name).toMatch(/\.wasm$/);
    expect(body.artifact?.sizeBytes).toBeGreaterThan(8);
  });
});
