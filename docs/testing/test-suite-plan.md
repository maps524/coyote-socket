# CoyoteSocket CDP E2E Test Suite — Final Build Sheet

**Status:** Approved spec. Merges three design plans (harness / coverage / reliability) and two adversarial reviews (gaps-flake / feasibility) into one implementable plan. All contested facts were re-verified against the repo; verified ground truth is in §0.

**One-line summary:** A serial Playwright suite that attaches over CDP to the already-running WebView2 (`:9224`), drives the real app with trusted input, asserts both DOM and backend state, and fails any test that leaks a console error — with invoke-based snapshot/restore so the user's real presets/settings/hardware are never harmed.

---

## 0. Ground truth (verified in repo — do not re-derive)

| Fact | Value | Source |
|---|---|---|
| CDP endpoint | WebView2 on `:9224`, gated by env `COYOTE_REMOTE_DEBUG_PORT` → `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS --remote-debugging-port` | `src-tauri/src/main.rs:1240-1249` |
| CDP only live when | binary launched by the **dev-server daemon** (`npm run dev`). `npm run tauri:dev` / legacy `tauri-dev` do **not** set the env var → no CDP | `.claude/skills/dev-server/services/coyote-bin.mjs:26` |
| Backend invoke | `window.__TAURI_INTERNALS__.invoke(cmd, args)` — `withGlobalTauri` is OFF | `tauri.conf.json` (no `withGlobalTauri`); gotchas.md:45-48 |
| **User data location** | `settings.json` / `presets.json` sit **next to the exe** = `src-tauri/target/release-fast/` (profile `release-fast`, NOT `release`, NOT `%APPDATA%`) | `settings.rs:566-572, 810-816`; `coyote-bin.mjs:7` |
| Disk writes | 500ms-debounced writer behind in-memory `RwLock`. **File-level edits while app runs get clobbered.** Restore MUST go through invoke. | `settings.rs` |
| Windows | `main` **and** `splashscreen`; splash navigates to `{base}/splashscreen.html` under DEV_URL. Resolve target by URL, filter `splash`. | `main.rs:1368` |
| No presets/settings change event | Backend emits only `bus-update`, `connection-changed`, `output-pause-changed`, `waveform-sample`, `battery-changed`, `devices-discovered`, `backend-log`, `resolved-update`, `gamepad-raw`. **Invoke-seeded state is invisible to the mounted frontend until a reload.** | `main.rs:135-245`; `App.svelte:470` |
| WS input server | binds `0.0.0.0` by design (LAN clients needed — do NOT revert). Node 22 has global `WebSocket` client. | `net.rs:77` |
| `data-testid` in `src/` | **zero today** — commit #0 adds them | verified |
| Lifecycle daemon | `node .claude/skills/dev-server/cli.mjs` on `:9860`, JSON `status`, `restart vite`, `restart coyote-bin`, multi-agent build lock; logs at `.claude/skills/dev-server/state/logs/` | `cli.mjs` |

### Real command surface (use these exact names)
`get_full_state`, `get_app_settings` / `save_app_settings`, `get_presets` / `save_preset` / `delete_preset` / `rename_preset` / `reorder_presets`, `get_output_paused` / `set_output_paused` / `toggle_output_paused`, `start_websocket_server(port)` / `stop_websocket_server`, `get_websocket_status` / `get_websocket_port`, `get_axis_values`, `get_channel_intensities`, `get_connection_status`, `disconnect_bluetooth_device`, `apply_channel_config`, `set_channel_max_intensity`, `read_logs`, `save_gamepad_bindings` / `get_gamepad_bindings` / `set_gamepad_engine` / `get_gamepad_status`, `get_discovered_bluetooth_devices` / `start_device_scan`.

**Commands that DO NOT exist** (referenced in draft plans — never use): `get_settings` (→ `get_app_settings`), `get_channel_state` (→ `get_full_state` / `get_channel_intensities`). There is **no** "set intensity to 0" command — the real safety lever is `set_output_paused(true)`.

---

## 1. Tool choice — DECIDED: `@playwright/test` over `connectOverCDP`

Attach to the existing WebView2; **never download a browser**. Rationale (all three plans + both reviews agree):

- Auto-waiting locators + `expect()` retry-polling + `expect.poll()` — the single biggest anti-flake lever, and exactly what the async-mount timing constraint needs. Re-implementing this by hand is the #1 source of bespoke-runner flake.
- `Input.dispatchMouseEvent` / `dispatchKeyEvent` = **trusted** events, identical fidelity to a human — required because Svelte 5 delegated handlers behave differently under synthetic `element.click()`.
- `page.on('pageerror')` + `page.on('console')` give structured error capture for free — the regression net for the two migration bugs.
- Serial control (`workers:1`), traces, HTML report, failure screenshots — free.

**Install weight:** the `@playwright/test` npm package only (~50 MB `node_modules`, no browser binaries). `connectOverCDP` attaches to the app's own Chromium (WebView2), an officially supported scenario. **Never run `playwright install`.**

Bespoke runner over the `panels` CLI is rejected: one process spawn per action is slow, output is stringly-typed, and it re-invents auto-wait. **The `panels` CLI stays as the interactive/agent debug tool; the suite is a separate CDP client.** They must not drive the window concurrently (see §6 lock).

---

## 2. Dependencies & npm scripts

```jsonc
// package.json
"devDependencies": {
  "@playwright/test": "^1.55.0"   // pin exact minor at install time; the ONLY new dep
}
"scripts": {
  "test:e2e":        "node e2e/run.mjs",
  "test:e2e:smoke":  "node e2e/run.mjs --grep @smoke",
  "test:e2e:fast":   "node e2e/run.mjs --no-vite-restart",
  "test:e2e:report": "playwright show-report e2e/.report",
  "test:e2e:device": "cross-env COYOTE_TEST_DEVICE=1 node e2e/run.mjs --grep @device --allow-device"
}
```

- `.npmrc`: no browser download needed (`@playwright/test` alone doesn't fetch browsers), but add `PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1` as belt-and-suspenders.
- `.gitignore`: `e2e/.report/`, `e2e/.state/`, `e2e/.artifacts/`.
- `cross-env` only needed for the `@device` script; local dev sets env in `run.mjs`. Optional.

---

## 3. Directory & file layout

```
e2e/
  run.mjs                     # wrapper: preflight → build-lock → snapshot → `playwright test` → finally restore+unlock
  playwright.config.ts        # workers:1, fullyParallel:false, retries per §7, outputDir e2e/.artifacts
  global-setup.ts             # re-verify CDP + app-ready (fail-fast if run without run.mjs)
  global-teardown.ts          # invoke-restore + safe-stop (belt; run.mjs finally is the primary)
  fixtures/
    app.ts                    # connect fixture, appReady wait, error+heartbeat taps
    state.ts                  # snapshot / restore / seed / per-file reload fixtures
    safety.ts                 # hardware-safety auto-fixture
    console-allowlist.ts      # reviewed known-noise list (EMPTY to start)
  helpers/
    invoke.ts                 # invoke<T>() wrapper w/ timeout + hardware denylist gate
    devserver.ts              # JSON client for daemon :9860 (status / restart vite / build-lock / log tail)
    lock.ts                   # cross-agent CDP lockfile (O_EXCL)
    ws-tcode.ts               # Node WebSocket client for T-Code end-to-end tests
    selectors.ts              # central data-testid map (renames touch one file)
  tests/
    00-smoke.spec.ts          # @smoke — runs first, canary
    connection.spec.ts
    presets.spec.ts
    channels.spec.ts
    settings.spec.ts
    gamepad.spec.ts
    input-monitor.spec.ts     # WS T-Code end-to-end
    safety.spec.ts            # no-input decay, pause-stops-output, backend cap
    components/*.spec.ts       # per-control behavior (built as data-testids land)
  .state/                     # gitignored: snapshot-<runid>.json, cdp.lock, disk-backup-<runid>/
  .report/  .artifacts/       # gitignored
```

---

## 4. Prerequisite app changes (COMMIT #0 — must land before any test)

These are small, high-value frontend changes. Tests literally cannot run without #0a.

**#0a — App-ready flag.** In `App.svelte`, after the initial `get_presets` + `get_app_settings` invokes resolve on mount:
```ts
document.documentElement.dataset.appReady = '1';
```
Every connect/reload gates on `[data-app-ready]`. This is the canonical "async mount data arrived" signal — it replaces every mount-timing sleep. **Do NOT gate readiness on `get_presets().length > 0`** — that deadlocks on an empty/fresh preset file.

**#0b — ~15 sparse `data-testid`s** on stable roots (add more as specs demand). Central list in `helpers/selectors.ts`:
`app-root`, `preset-bar`, `preset-name-input`, `preset-save`, `preset-reorder-open`, `channel-a-card`, `channel-b-card`, `param-{channel}-{name}` (each RangeSliderWithIndicator), `settings-gear`, `dialog-root`, `reorder-row`, `reorder-delete`, `engine-select`, `output-pause`, `input-open`, `status-input`, `status-output`, `input-monitor`.
Until a control has a testid, fall back to `getByRole('button', {name})` / text — **never Tailwind class selectors** (Svelte scope hashes).

**#1 (RECOMMENDED, not blocking) — `COYOTE_PROFILE_DIR` env override** in `get_settings_path()` / `get_presets_path()` (3 lines each, mirrors the existing `COYOTE_REMOTE_DEBUG_PORT` gating). When set, settings/presets read/write from that dir instead of exe-adjacent. This makes both local and CI runs use a **disposable sandbox profile**, deleting the entire "don't corrupt user data" risk class. If shipped, the dev-server plugin passes it through and `run.mjs --sandbox` seeds a temp dir from `e2e/fixtures/profile/`. Until then, the invoke-based snapshot/restore in §5 is the safety mechanism.

---

## 5. Data-safety strategy (the non-negotiable core)

**Rule: never touch `settings.json` / `presets.json` on disk while the app runs.** The in-memory state + 500ms debounced writer will clobber any file edit. All reset flows **in-band through invoke**, keeping memory and disk coherent.

### Three protection layers

**Layer A — Suite snapshot/restore (belt), in `run.mjs`:**
1. Before Playwright starts, connect via CDP and snapshot:
   `snapshot = { settings: invoke('get_app_settings'), presets: invoke('get_presets'), outputPaused: invoke('get_output_paused') }`
2. Write to `e2e/.state/snapshot-<runid>.json` — **timestamped, gitignored, never overwritten** (an aborted prior run's snapshot is never lost). **NOT** under Playwright's `outputDir` (Playwright wipes that on start — that would be a data-loss footgun).
3. Additionally copy the two real files from `src-tauri/target/release-fast/` to `e2e/.state/disk-backup-<runid>/` as **disaster recovery only** — restored manually, app stopped.
4. `finally` (survives SIGINT): restore via `save_app_settings(snapshot.settings)`; presets via **diff-and-repair** — delete `__e2e_*` presets, re-`save_preset` any missing originals, `reorder_presets` to original order; restore `outputPaused`. Then `expect.poll` `get_presets`/`get_app_settings` until they deep-equal the snapshot (confirms the debounced write path flushed correct data).

**Layer B — `__e2e_` namespace convention (suspenders):** every preset/setting a test creates is prefixed `__e2e_` (e.g. `__e2e_reorder_1`). Destructive tests (delete/reorder/rename) operate **only on `__e2e_` presets they seeded themselves** — never on user presets. Reorder tests seed 3-4 `__e2e_` presets and assert relative order of the seeded items only. At suite start, any stale `__e2e_*` (crashed prior run) is swept immediately.

**Layer C — Sandbox profile (if #1 shipped):** disposable `COYOTE_PROFILE_DIR` makes A and B redundant. Recommended as the eventual default.

### The seed→reload boundary (critical, from feasibility F3)
Invoke-seeded state is **invisible to the mounted frontend** (no `presets-changed` event). Therefore: **every invoke-seed that a test will assert on via UI must be followed by `page.reload()` + appReady wait.** Fold seeding into the per-file reload fixture. Per-test invoke reset can only restore *backend* truth; any UI assertion on seeded data lives after a reload boundary.

### Fresh-state tiers (no fixed sleeps)
- **Tier 0 — preflight Vite restart (once/run):** busts Vite's optimizer/module-graph stale cache. Default: **unconditional once per run** (a few honest seconds); skip with `--no-vite-restart` for fast iteration. (The mtime heuristic is rejected — a days-running Vite makes "src newer than start" always true.) Never restart Vite mid-suite.
- **Tier 1 — per-file reload (worker fixture):** one `page.reload({waitUntil:'load'})` + appReady wait per spec file (~1-2s). Clears all frontend runtime state (stores, open dialogs, dnd state). Tests in a file share the reloaded page.
- **Tier 2 — per-test reset (fast, no reload):** afterEach deletes `__e2e_*` presets, restores any settings section the test **declared** it touched (`test.info().annotations`), and **waits for debounce quiescence** (see below). Dialogs closed via bounded Escape/fallback.
- **Tier 3 — `@dirty` tag:** a test that asserted a crash / poisoned the DOM tags `@dirty`; the fixture forces a reload before the next test.

### Debounce quiescence at reset (from gaps-flake #14 — the biggest serial-flake vector)
A dragged slider's 500ms debounced save can fire *after* a reset, polluting the next test. Tier-2 reset must **poll `get_app_settings` until stable across two reads ≥600ms apart** before proceeding. If it doesn't settle in 3 reads, escalate to Tier-1 reload.

---

## 6. Serial execution & cross-agent mutual exclusion

- `playwright.config.ts`: `workers:1`, `fullyParallel:false`, no sharding. One CDP client, one Page via worker fixture.
- **Cross-process lock** (`helpers/lock.ts`): `e2e/.state/cdp.lock` = `{pid, started}` created `O_EXCL` by `run.mjs`. Stale (dead pid) → break it. Prevents two suite runs and flags "tests are driving the window" for other agents/`panels`.
- **Hold the dev-server build lock for the whole run** (from gaps-flake #16): this is a multi-agent repo; another agent's rebuild at minute 2 kills the window. `run.mjs` acquires the daemon's build lock via `cli.mjs` at preflight and releases in `finally` — not just a preflight check.
- **Never `page.close()`** (closes the real window over CDP) and **never `browser.close()`** on a `connectOverCDP` browser — use `browser.disconnect()` / let the process exit. Lint-ban `.close()` on the shared page/browser. (feasibility F7)
- **Crash short-circuit:** a fixture listens for CDP disconnect / page crash; on either, abort the whole run immediately, dumping the last 200 lines of `coyote-bin.log` + `vite.log` into the report. Running 40 more tests against a dead window = 40 useless timeouts.

---

## 7. Timeouts & retries

| Layer | Local | CI |
|---|---|---|
| expect/action timeout | 5s | 10s |
| per-test timeout | 30s | 60s |
| **retries** | **0** | **1 (report-only)** |
| preflight (CDP/app up) | 30s | 120s (cold build) |
| trace | `retain-on-failure` | `retain-on-failure` |

- **Retries never encode recovery logic.** Local `retries:0` surfaces flake immediately (a failed-to-mount app is exactly the migration-regression class the suite exists to catch — masking it with a retry+Vite-restart is actively harmful; that draft design is rejected). CI `retries:1` is a detection net: a test passing on retry is reported `flaky`; nightly fails the build on `flaky > 0`.
- **Live values oscillate** (10Hz device loop / tick engine): assertions on live intensities/axes use **range/predicate matchers inside `expect.poll`**, never exact equality on a moving number, never latency-window assertions (no "≤50ms"/"≥500ms" — assert eventual state only).

---

## 8. Harness module API (signatures)

### `helpers/invoke.ts`
```ts
const HARDWARE_DENYLIST = ['connect_bluetooth_device', 'send_coyote_command'];

/** Backend call via internals object. Rejects hardware commands unless COYOTE_TEST_DEVICE=1. */
export async function invoke<T = unknown>(page: Page, cmd: string, args?: object, opts?: { timeout?: number }): Promise<T>;

/** expect.poll-friendly: returns a getter to feed web-first assertions. */
export function pollInvoke<T>(page: Page, cmd: string, args?: object): () => Promise<T>;
```
The denylist converts the "never drive hardware" convention into a mechanism (gaps-flake #9). A CI grep bans raw `__TAURI_INTERNALS__.invoke` outside `helpers/invoke.ts`.

### `fixtures/app.ts`
```ts
export const test = base.extend<{ app: AppDriver }>({ /* worker+test scoped */ });

class AppDriver {
  page: Page;
  invoke<T>(cmd: string, args?: object): Promise<T>;
  waitReady(): Promise<void>;              // waitFor [data-app-ready]; asserts __TAURI_INTERNALS__ present
  reload(): Promise<void>;                 // page.reload + waitReady  (Tier 1)
  gotoTab(name: string): Promise<void>;
  openDialog(testid: string): Promise<Locator>;   // click + assert dialog content visible
  closeAllDialogs(): Promise<void>;        // bounded: 3× Escape, then click close control, then FAIL naming the stuck dialog
  errors(): { console: string[]; pageerrors: string[] };  // collected this test
  safeStop(): Promise<void>;               // set_output_paused(true); disconnect_bluetooth_device; stop_websocket_server
}
```
- `waitReady()` gates on `[data-app-ready]` only (no length poll).
- `closeAllDialogs()` is **bounded** (gaps-flake #15): the shipped regression class is "dialog that won't close" — an unbounded Escape loop would turn every subsequent reset into a timeout. 3 attempts → fallback click → hard fail naming the dialog.

### `fixtures/state.ts`
```ts
export function snapshotState(page: Page): Promise<Snapshot>;          // settings + presets + outputPaused
export function restoreState(page: Page, snap: Snapshot): Promise<void>; // invoke-only diff-and-repair + poll-verify
export function seedPresets(page: Page, presets: SeedPreset[]): Promise<void>;  // save_preset __e2e_*  (caller MUST reload after)
export function sweepE2ePresets(page: Page): Promise<void>;            // delete all __e2e_*
export function waitDebounceQuiescent(page: Page): Promise<void>;      // get_app_settings stable across 2 reads ≥600ms apart
```

### `fixtures/safety.ts` — auto-applied to EVERY test
```ts
// beforeAll (worker):
//   assert get_connection_status().bluetooth_connected === false
//     → if connected: ABORT the suite (unless --allow-device, which forces set_output_paused(true) first)
//   set_output_paused(true)   // real interlock; emits output-pause-changed so UI syncs
// afterEach: re-assert output_paused true (unless test declared @pause-exempt); waitDebounceQuiescent
// afterAll:  restore original outputPaused; stop_websocket_server if a test started it;
//            disconnect_bluetooth_device defensively.  try/finally chained so a crash still runs it.
```
Uses **real commands only** (gaps-flake #2): `set_output_paused`, `disconnect_bluetooth_device`, `stop_websocket_server`, `apply_channel_config` — never the imaginary "zero intensities" command.

### `helpers/devserver.ts`
```ts
export function status(): Promise<DaemonStatus>;   // vite/coyote-bin up?, startedAt, build phase
export function restartVite(): Promise<void>;      // then poll :1421 for 200
export function acquireBuildLock(runid: string): Promise<Release>;
export function tailLog(name: 'coyote-bin'|'vite', n: number): Promise<string>;
```

### `helpers/ws-tcode.ts`
```ts
// Opens ws://127.0.0.1:<get_websocket_port> from Node, asserts connected-client count first
export function openTcodeClient(port: number): Promise<TcodeClient>;
interface TcodeClient { send(cmd: string): void; close(): Promise<void>; }
```

### App-lifecycle sequence (`run.mjs`)
1. `devserver.status()` → if daemon/vite/coyote-bin down: `npm run dev`, poll status until up (never `cargo`/`tauri` directly). Detect "coyote-bin absent but tauri-dev running" → error "switch to `npm run dev`" (don't restart-loop).
2. Tier-0 Vite restart (unless `--no-vite-restart`) → poll `:1421` 200.
3. Poll `:9224/json/version` until 200 (30s). If coyote-bin up but CDP absent → `restart coyote-bin` once, re-poll, then hard-fail with diagnostic. Refuse to start while a dev-server **build is in progress**.
4. Acquire CDP lock + hold build lock. Connect, resolve main window by URL (`startsWith(VITE) && !includes('splash')`), `page.reload()` → `waitReady()`.
5. `snapshotState` → write `snapshot-<runid>.json` + disk-backup. `sweepE2ePresets`.
6. `exec playwright test`. In `finally` (SIGINT-safe): `restoreState` + `safeStop` + release locks.

`global-setup.ts` re-verifies CDP + app-ready independently (setup and workers are separate processes — the Page does NOT carry over), so a bare `playwright test` fails fast with "run npm run test:e2e" instead of hanging.

---

## 9. Regression net (catches the two shipped migration bugs)

Both bugs — the effect recursion loop and `props_invalid_value` silently aborting a dialog — share one signature: **a console error nobody asserted on.** Four mechanisms:

1. **Zero-error budget, every test:** `app` fixture installs `page.on('console', … type==='error')` + `page.on('pageerror')` + an in-page `window.onerror`/`unhandledrejection` hook (re-installed after every reload). afterEach fails the test if the buffer is non-empty, attaching messages. Catches `effect_update_depth_exceeded`, `props_invalid_value`, `state_unsafe_mutation`, `ownership_invalid_mutation`. Known-noise → `console-allowlist.ts` (empty to start, reviewed additions only).
2. **Heartbeat probe** (gaps-flake #12): a hard effect loop pegs the renderer and can stall `console` delivery → generic timeout, no diagnosis. afterEach runs `page.evaluate('1+1')` with a 2s budget; a hung renderer fails fast **named as a hang**, not a mystery timeout.
3. **Dialog-actually-opened assertions:** every modal test asserts dialog *content is visible* (via `openDialog`), not just that the click fired — exactly what `props_invalid_value` broke.
4. **Smoke first** (`00-smoke.spec.ts`, `@smoke`): app-ready, open every tab, open+close every modal, mount every settings panel, idle 2s — asserting only "appeared, closed, zero console errors, heartbeat alive." Cheap canary; would have caught both migration bugs on day one. Pre-commit gate; keep under ~45s.

**Known limitation (state, don't hide):** `props_invalid_value` / `effect_update_depth_exceeded` are Svelte **DEV-mode** diagnostics; the suite tests the Vite dev build, so the zero-error net is strongest there. One release-gate smoke against a built binary (no `DEV_URL`) is a worthwhile phase-4 addition.

---

## 10. Input fidelity & waiting

- **All user actions via trusted Playwright CDP input:** `locator.click()`, `page.keyboard`, `page.mouse`. **`page.evaluate`-based clicks are banned in tests** (lint-enforced) — Svelte 5 delegation differs on synthetic events.
- **dnd (svelte-dnd-action):** `page.mouse` down → 2 small moves >3px → stepped moves to target → up. Resolve row locators by text/`data-testid` **per step** (positional selectors go stale mid-drag). Assert resulting order via `expect.poll` on DOM order, never a fixed post-drag sleep.
- **Sliders:** focus + `ArrowRight`/`ArrowLeft` (deterministic) or `dragTo`; assert the **bound value**, never pixels.
- **Reads:** web-first assertions (`toBeVisible`/`toHaveText`/`toHaveValue`) for DOM; `expect.poll(pollInvoke(...))` for backend truth. Never `waitForTimeout` (lint-banned outside `helpers/`, each use needs a justifying comment; target zero).
- **Focus discipline** (gaps-flake #18, #19): the suite drives the user's live visible window. Drag/capture specs assert `document.hasFocus()` first. **Blur to body before any global-shortcut keypress** (else Space re-activates a focused button = double toggle; else typing into a name field leaks `e`/`a`/`d` into parameter shortcuts). Text-entry tests confirm focus IS in the input; shortcut-action tests confirm focus is NOT.

---

## 11. Hardware safety (invariants)

- Default suite runs with the device **disconnected** and **`output_paused=true` held suite-wide** (backend interlock). No test calls `connect_bluetooth_device` / `send_coyote_command` (denylist-gated in `invoke.ts`). `start_device_scan` allowed, tagged `@bt-optional`, never followed by connect.
- **"Connection" tests use the WebSocket path, not hardware:** start WS server, open a raw `ws://` client from Node, send T-Code, assert `get_axis_values` + monitor UI. True end-to-end input→processing→UI with zero stim risk. Before asserting values, **assert the connected-client count is exactly the test's own client** — the `0.0.0.0` bind means a stray LAN client (e.g. a Lovense game) could inject T-Code mid-test (gaps-flake #11). `@device` runs additionally require zero foreign clients.
- **Pause-toggle conflict resolved** (gaps-flake #5, feasibility F8): the pause-toggle test (S10) is tagged `@pause-exempt`; it saves the flag, exercises the toggle, and its afterEach restores `output_paused=true`; the safety fixture re-asserts paused after. No other test disarms the interlock.
- `@device` tests (excluded by default, `COYOTE_TEST_DEVICE=1` + `--allow-device`) may only ever assert at **minimum intensity**; any ramp assertion reads UI/backend state, never held real output.

---

## 12. FIRST-BATCH tests (build + pass in this order)

Prerequisite: commit #0 (app-ready flag + testids) is landed. Each test: **assert DOM AND backend state**, and inherits the zero-error + heartbeat net. Soften unverified cosmetic UI assertions (e.g. "dirty indicator clears") to existence/value; assert truth via `get_presets`/`get_full_state`.

| # | File | Tag | User action (trusted input) | Assertions |
|---|---|---|---|---|
| **B1** | `00-smoke.spec.ts` | `@smoke` | reload; `waitReady` | channel A+B cards, preset bar, status pills, monitor visible; splash gone; `get_full_state` resolves with sane shape; **zero console errors**; heartbeat alive. *(recursion-loop net)* |
| **B2** | `00-smoke.spec.ts` | `@smoke` | click settings gear; click each of the 5 tabs (general/buttplug/connection/shortcuts/gamepad); close via X, reopen, close via Escape | each tab renders content; dialog **content visible** each time; dialog actually closes both ways. *(`props_invalid_value` net — the exact shipped bug)* |
| **B3** | `presets.spec.ts` | | seed 3 `__e2e_` presets (invoke) → **reload**; click reorder-open | modal title "Reorder Presets"; row count == seeded count; each row shows grip + name; close via Done / Escape / X (reopen between). |
| **B4** | `presets.spec.ts` | | in reorder modal: trash `__e2e_x` → popover → Cancel; reopen; trash → Delete | popover opens/closes; row kept after Cancel, removed after Delete; `get_presets` lacks `__e2e_x` after confirm, contains it after cancel. |
| **B5** | `presets.spec.ts` | | drag Channel A slider to a distinct value; type `__e2e_saved` in name input (**focus in field**); click save | preset chip appears; `get_presets` contains `__e2e_saved` with exact channelA/B source values. |
| **B6** | `presets.spec.ts` | | seed a preset with known values (invoke) → **reload**; select it | all param sliders reflect preset values; `get_full_state` channel config matches (poll for debounce). |
| **B7** | `channels.spec.ts` | | real mouse-drag Channel A frequency thumb (static mode) | slider value label updates; `get_full_state` frequency changed (poll, no timing-window assertion). |
| **B8** | `connection.spec.ts` | | click "Open Input"; then "Close Input" | pill → connected; button flips to destructive "Close Input"; `get_websocket_status` true→false; port from `get_websocket_port`. |
| **B9** | `settings.spec.ts` | | change processing-engine Select to each `PROCESSING_ENGINES` value, back to v1 | select reflects; peak-fill control appears only for v2-detailed; `get_full_state` engine field matches (poll). |
| **B10** | `settings.spec.ts` | `@pause-exempt` | click output-pause; blur to body; press Space | icon flips Pause↔Play both ways; `get_output_paused` flips; afterEach restores paused. *(Space double-toggle guarded by blur.)* |
| **B11** | `components/button.spec.ts` | | one representative enabled button: computed `cursor==='pointer'`; trusted click fires | targeted (not a whole-screen sweep) — pins regression f8f6a23 + Svelte-5 delegation check. |
| **B12** | `input-monitor.spec.ts` | | Open Input; Node WS client connects; assert client count == 1; send `L0500` | InputMonitor L0 axis updates; `get_axis_values().L0 ≈ 0.5` (range matcher, poll). Teardown: send `L0000`, close ws, close input. *(flagship end-to-end — the app's reason to exist)* |

Build order: **B1 → B2 → B3 → B4 → B5 → B6 → B7 → B8 → B9 → B10 → B11 → B12.** B1+B2's error budget alone would have caught both shipped regressions.

---

## 13. Second wave (after first batch is green)

Safety-behavior tests — the highest-value coverage the draft plans omitted (gaps-flake #10), all hardware-free via WS input + `expect.poll` range assertions on `get_channel_intensities`:

- **No-input decay:** send `L0999`, kill input, poll intensities → decays/zeros per configured no-input behavior. *(most safety-critical assertable flow; absent from all drafts)*
- **Pause stops output:** stream WS input while `output_paused=true`, assert `get_channel_intensities` stays flat.
- **Backend max-intensity cap:** drive WS input past a set cap, assert computed output respects it (backend clamp, not just UI slider clamp).
- **Abrupt WS disconnect:** kill the socket mid-stream (not graceful close), assert held intensity releases safely.
- **Curve/transform correctness:** linked + exponential param → assert transformed output values in range.

Then: static↔linked switch, keyboard shortcuts (blur-guarded), shortcut rebind capture, gamepad-binding UI (**seed via `save_gamepad_bindings`, assert rebind-capture enter/exit, `set_gamepad_engine` round-trip — NO JS Gamepad stub; physical input is a manual `@hardware` test**, feasibility F4), general-settings persistence round-trip (assert eventual state, not timing), ecosystem scoping, logs panel, reorder-drag persistence, per-component sweeps (Select, Toggle, PortInput, TransformsEditor, ScalarInputControl, RangeSliderWithIndicator dual-handle).

Cut/downgrade (gaps-flake E): whole-screen `cursor:pointer` sweep → one targeted assertion (B11); tooltip-hover → best-effort or drop; no invented command counts in docs.

**Honest budget:** full suite ~8-12 min serial (not the drafts' optimistic <4 min once dnd drags, debounce quiescence, and WS round-trips land). Smoke (`@smoke`) stays <45s as the pre-commit gate; full suite is on-demand/CI.

---

## 14. CI (phase-4 spike, not a design commitment)

GitHub Actions `windows-latest` (interactive desktop session — WebView2 has no headless mode, but the real window opens): checkout → `npm ci` → `cargo build --profile release-fast` (cached via `Swatinem/rust-cache`) → start dev-server daemon with `COYOTE_PROFILE_DIR=<temp>` (sandbox) + `COYOTE_REMOTE_DEBUG_PORT=9224` → `run.mjs` preflight → tests → upload `e2e/.report/` + traces + `coyote-bin.log`. No secrets, no hardware, WS-only connection tests. `retries:1` report-only; nightly fails on `flaky>0`. Keep as a spike — the WebView2-GUI-on-CI assumption is plausible but unproven for this app.

---

## 15. Build-out order (summary)

1. **Commit #0:** app-ready flag + ~15 `data-testid`s. *(nothing runs without it)*
2. **Harness core:** `run.mjs` preflight + build-lock + CDP lock, `app` connect fixture, error+heartbeat budget, `invoke` w/ denylist, `00-smoke.spec.ts`. *(catches both migration-bug classes for every screen smoke touches)*
3. **Safety fixture + snapshot/restore + `__e2e_` namespace + debounce quiescence.** Presets flow (B3-B6 — reorder-modal regression lives here).
4. **First batch remainder** (B7-B12), including WS T-Code end-to-end.
5. **Second wave** safety-behavior tests, settings/channels/gamepad, per-component sweeps.
6. **(Recommended)** `COYOTE_PROFILE_DIR` Rust override → sandbox default → CI workflow.

**Key paths:** harness at `C:/Dev/Repos/hobby/electrado/coyote-socket/e2e/`; user data at risk (until #1): `src-tauri/target/release-fast/{settings.json,presets.json}`; lifecycle CLI: `.claude/skills/dev-server/cli.mjs`; CDP gate: `main.rs:1240-1249`; settings/presets paths: `settings.rs:566,810`; emitted events (no presets-changed): `main.rs:135-245`; WS bind: `net.rs:77`; mount fetch / splash close: `App.svelte:470`, `main.rs:1368`.
