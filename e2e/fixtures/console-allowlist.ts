// Reviewed known-noise console messages. EMPTY to start — the zero-error budget
// is the whole regression net (it would have caught both shipped migration bugs:
// the effect recursion loop and props_invalid_value silently aborting a dialog).
//
// Add entries ONLY after a human review confirms the message is benign and
// unavoidable. Each entry is a RegExp tested against the full console text.
// Keep this list as short as humanly possible.
export const CONSOLE_ALLOWLIST: RegExp[] = [
  // (intentionally empty)
];

// Console warnings are normally ignored, EXCEPT Svelte dev-mode diagnostics,
// which are how props_invalid_value / ownership warnings surface. Any warning
// matching this is treated as an error.
export const SVELTE_DIAGNOSTIC_RE =
  /(effect_update_depth_exceeded|props_invalid_value|state_unsafe_mutation|ownership_invalid_mutation|ownership_invalid_binding|binding_property_non_reactive|legacy_recursive_reactive_block|svelte\.dev\/e\/|\[svelte\])/i;

/** True if a captured console/pageerror message should FAIL the test. */
export function isFatalConsole(type: string, text: string): boolean {
  if (CONSOLE_ALLOWLIST.some((re) => re.test(text))) return false;
  if (type === 'error') return true;
  if (type === 'warning') return SVELTE_DIAGNOSTIC_RE.test(text);
  return false;
}
