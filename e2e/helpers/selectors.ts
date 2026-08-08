// Central selector map. Renames touch this file only.
//
// Convention: prefer stable `data-testid`s (added in commit #0). Where a control
// has no testid yet, tests fall back to getByRole / text — NEVER Tailwind class
// selectors (Svelte scope-hashes class names, and Vite HMR rehashes them).
//
// Add testids to the frontend as specs demand; register them here.

export const sel = {
  // Roots / readiness
  appRoot: '[data-testid="app-root"]',
  appReady: '[data-app-ready]',

  // Preset bar
  presetBar: '[data-testid="preset-bar"]',
  presetNameInput: '[data-testid="preset-name-input"]',
  presetSave: '[data-testid="preset-save"]',
  presetReorderOpen: '[data-testid="preset-reorder-open"]',

  // Channels
  channelCard: (ch: 'a' | 'b'): string => `[data-testid="channel-${ch}-card"]`,

  // Output / engine
  engineSelect: '[data-testid="engine-select"]',
  outputPause: '[data-testid="output-pause"]',

  // Settings
  settingsGear: '[data-testid="settings-gear"]',

  // Reorder modal
  reorderRow: '[data-testid="reorder-row"]',
  reorderRowByName: (name: string): string =>
    `[data-testid="reorder-row"][data-preset-name="${cssEscape(name)}"]`,
  reorderDelete: '[data-testid="reorder-delete"]',

  // Input monitor
  inputMonitor: '[data-testid="input-monitor"]',

  // Connection (input pill + its popover toggle)
  statusInput: '[data-testid="status-input"]',
  inputOpen: '[data-testid="input-open"]',
} as const;

// Role/text-based fallbacks (no testid on the target yet). These return the
// bits a test feeds to page.getByRole / getByText.
export const role = {
  // Dialog.svelte renders role="dialog" on its content root; identify by title.
  dialog: 'dialog' as const,
  // Buttons that carry visible text.
  openInputText: /Open Input/i,
  closeInputText: /Close Input/i,
  doneText: /^Done$/i,
  cancelText: /^Cancel$/i,
  deleteText: /^Delete$/i,
  // Settings tabs (TabsClassic renders these as tab-role controls / buttons).
  settingsTabs: ['General', 'Buttplug', 'Connection', 'Shortcuts', 'Gamepad'] as const,
} as const;

// data-preset-name carries arbitrary user text; keep the attribute selector safe.
function cssEscape(s: string): string {
  return s.replace(/["\\]/g, '\\$&');
}
