# CoyoteSocket CDP E2E suite

A **serial** Playwright suite that attaches over CDP to the already-running
WebView2 (`:9224`), drives the real app with trusted input, asserts both DOM and
backend state, and fails any test that leaks a console error. See the full spec
at `docs/testing/test-suite-plan.md`.

## Run it

```bash
npm install            # installs @playwright/test (NO browser download — see .npmrc)
npm run dev            # app must be up via the dev-server daemon (sets CDP + release-fast bin)
npm run test:e2e:smoke # the <45s canary (@smoke) — run this first
npm run test:e2e       # full first batch
```

- `npm run test:e2e` → the `run.mjs` wrapper (preflight → Vite restart → CDP lock
  → snapshot → `playwright test` → restore). **Always use the wrapper.** A bare
  `playwright test` is guarded by `global-setup.ts` and will fail fast telling you
  to use it.
- `npm run test:e2e:fast` → skip the Tier-0 Vite restart (fast local iteration).
- `npm run test:e2e:report` → open the HTML report.
- `npm run test:e2e:device` → `@device` tests, `COYOTE_TEST_DEVICE=1 --allow-device`
  (only ever asserts at minimum intensity; default suite runs disconnected).

## What it never does

- Never downloads a browser (attaches to WebView2's own Chromium).
- Never `page.close()` / `browser.close()` on the shared window/connection.
- Never drives hardware: `connect_bluetooth_device` / `send_coyote_command` are
  denylisted in `helpers/invoke.ts`; `output_paused=true` is held suite-wide.
- Never edits `settings.json` / `presets.json` on disk while the app runs — all
  reset flows go in-band through invoke (the 500ms debounced writer would clobber
  file edits).

## Layout

```
run.mjs                 wrapper: preflight, CDP lock, snapshot/restore, safe-stop
playwright.config.ts    workers:1, fullyParallel:false, retries CI-only
global-setup.ts         fail-fast CDP + [data-app-ready] check (bare-run guard)
global-teardown.ts      belt restore (secondary to run.mjs finally)
fixtures/
  app.ts                CDP connect, main-window resolve, AppDriver, error+heartbeat net
  state.ts              snapshot/restore/seed/sweep/quiescence (invoke-only)
  safety.ts             hardware-safety auto-fixtures (interlock, disconnect check)
  console-allowlist.ts  zero-error budget (empty to start)
  index.ts              barrel — import { test, expect, sel, invoke } from '../fixtures'
helpers/
  invoke.ts             invoke() + hardware denylist (only sanctioned invoke site)
  devserver.ts          daemon :9860 client
  lock.ts               O_EXCL cross-agent CDP lock
  ws-tcode.ts           Node WebSocket T-Code client (Node 22 global WebSocket)
  selectors.ts          central data-testid + role/text map
tests/                  00-smoke (canary) + B3–B12 + gamepad/safety scaffolds
```

## Fresh-state tiers (no fixed sleeps)

- **Tier 0** — one Vite restart per run (busts stale dev-cache). `run.mjs`.
- **Tier 1** — `app.reload()` per test (`beforeEach`) → clean frontend state +
  re-armed error taps. The **seed→reload boundary**: invoke-seeded presets are
  invisible to the mounted frontend (no `presets-changed` event), so any UI
  assertion on seeded data must follow `app.reload()`.
- **Tier 2** — per-test reset (safety fixture afterEach): re-arm interlock, sweep
  `__e2e_*`, wait debounce quiescence.

## The regression net

`app.ts` fails a test if it leaks a console error / pageerror / Svelte dev
diagnostic (`props_invalid_value`, `effect_update_depth_exceeded`, …), and runs a
2s heartbeat so a pegged renderer fails **named as a hang**, not a mystery
timeout. B1+B2's budget alone would have caught both shipped migration bugs.

## Assumptions / things to verify on first green run

- **No generic build-lock endpoint** on the daemon: `run.mjs` waits for build
  idle at preflight rather than reserving the lock. The authoritative mutex is
  the CDP lockfile (`e2e/.state/cdp.lock`).
- **Backend arg shapes** confirmed against `main.rs`: `save_preset({preset})`,
  `delete_preset({name})`, `reorder_presets({names})`, `save_app_settings({settings})`,
  `set_output_paused({paused})`. Seeded presets derive `channelA/channelB` from
  `get_app_settings()` (guaranteed-valid `ChannelSettings`).
- **Shapes normalized defensively** where unconfirmed: `get_axis_values`,
  `get_channel_intensities`, `get_websocket_status` (array-vs-object /
  bool-vs-object). Tighten once the real shape is observed.
- **`data-app-ready`** (commit #0 in `App.svelte`) gates every connect/reload.
