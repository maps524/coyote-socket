// Barrel: the single import surface for every spec.
//   import { test, expect, sel, invoke } from '../fixtures';
//
// `test` carries the app driver + hardware-safety + zero-error/heartbeat net.
export { test, expect, AppDriver } from './safety';
export {
  snapshotState,
  restoreState,
  seedPresets,
  sweepE2ePresets,
  waitDebounceQuiescent,
  E2E_PREFIX,
} from './state';
export type { Snapshot, SeedPreset, PresetLike } from './state';
export { invoke, pollInvoke, HARDWARE_DENYLIST } from '../helpers/invoke';
export { sel, role } from '../helpers/selectors';
export { openTcodeClient } from '../helpers/ws-tcode';
export type { TcodeClient } from '../helpers/ws-tcode';
