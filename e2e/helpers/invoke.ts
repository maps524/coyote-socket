// Backend invoke wrapper — the ONLY sanctioned place that touches
// window.__TAURI_INTERNALS__.invoke (withGlobalTauri is OFF, so the internals
// object is the invoke channel). A CI grep bans raw __TAURI_INTERNALS__.invoke
// anywhere else.
//
// page.evaluate is banned for USER ACTIONS in tests (Svelte 5 event delegation
// differs on synthetic events); backend invoke through evaluate is a data
// channel, not a user action, and is explicitly allowed here.
import type { Page } from '@playwright/test';

// Hardware commands are refused unless the device harness is explicitly enabled.
// This turns the "never drive hardware" convention into a mechanism.
export const HARDWARE_DENYLIST = ['connect_bluetooth_device', 'send_coyote_command'];

const DEVICE_ENABLED = process.env.COYOTE_TEST_DEVICE === '1';
const DEFAULT_TIMEOUT = 8000;

export interface InvokeOpts {
  timeout?: number;
  /** Allow a denylisted hardware command (only honored when COYOTE_TEST_DEVICE=1). */
  allowHardware?: boolean;
}

/** Call a backend #[tauri::command] from the running WebView. */
export async function invoke<T = unknown>(
  page: Page,
  cmd: string,
  args: Record<string, unknown> = {},
  opts: InvokeOpts = {},
): Promise<T> {
  if (HARDWARE_DENYLIST.includes(cmd) && !(DEVICE_ENABLED && opts.allowHardware)) {
    throw new Error(
      `invoke("${cmd}") is hardware-gated. Refusing (COYOTE_TEST_DEVICE=${process.env.COYOTE_TEST_DEVICE ?? 'unset'}). ` +
        `This is the e-stim safety interlock — do not bypass it in a default run.`,
    );
  }
  const timeout = opts.timeout ?? DEFAULT_TIMEOUT;

  return page.evaluate(
    async ({ cmd, args, timeout }) => {
      const internals = (globalThis as any).__TAURI_INTERNALS__;
      if (!internals || typeof internals.invoke !== 'function') {
        throw new Error('__TAURI_INTERNALS__.invoke is not present — is this the main WebView?');
      }
      const call = internals.invoke(cmd, args) as Promise<unknown>;
      const guard = new Promise((_, reject) =>
        setTimeout(() => reject(new Error(`invoke("${cmd}") timed out after ${timeout}ms`)), timeout),
      );
      return (await Promise.race([call, guard])) as unknown;
    },
    { cmd, args, timeout },
  ) as Promise<T>;
}

/** expect.poll-friendly getter: `await expect.poll(pollInvoke(page,'get_presets')).toHaveLength(3)`. */
export function pollInvoke<T = unknown>(
  page: Page,
  cmd: string,
  args: Record<string, unknown> = {},
): () => Promise<T> {
  return () => invoke<T>(page, cmd, args);
}
