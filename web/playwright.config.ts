import { defineConfig, devices } from '@playwright/test';

const port = 7788;
// `just docker-test` points the smoke tests at a container instead of starting a daemon here.
const external = process.env.SPOTS_E2E_URL;

export default defineConfig({
  testDir: 'e2e',
  fullyParallel: true,
  use: { baseURL: external ?? `http://127.0.0.1:${port}` },
  projects: [{ name: 'chromium', use: { ...devices['Desktop Chrome'] } }],
  webServer: external ? undefined : {
    // The real daemon serving the built board, on a throwaway data dir that `just e2e` wipes first.
    // Its Orca bridge talks to the fake Orca, never a real one.
    command: `cargo run --quiet -- serve --port ${port}`,
    cwd: '..',
    env: {
      SPOTS_HOME: '.e2e',
      SPOTS_TOKEN: 'e2e-token',
      SPOTS_ORCA_BIN: 'tests/fake-orca',
      FAKE_ORCA_STATE: '.e2e/orca.json',
    },
    url: `http://127.0.0.1:${port}/healthz`,
    reuseExistingServer: false,
    timeout: 300_000,
  },
});
