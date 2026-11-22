import { defineConfig, devices } from "@playwright/test";

/** Smoke tests against a running Loom server with the demo app installed.
 * `e2e/run-local.sh` creates the database, installs the app, starts the
 * server and runs these tests. */
export default defineConfig({
  testDir: "./e2e",
  // Plugins the tests install; their own tests run in Loom.
  testIgnore: "**/fixtures/**",
  timeout: 30_000,
  retries: 0,
  workers: 1,
  reporter: [["list"]],
  use: {
    baseURL: process.env.LOOM_E2E_URL ?? "http://127.0.0.1:8800",
    trace: "retain-on-failure",
  },
  projects: [{ name: "chromium", use: { ...devices["Desktop Chrome"] } }],
});
