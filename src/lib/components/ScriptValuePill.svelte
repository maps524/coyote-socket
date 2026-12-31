<script lang="ts" module>
  /** Pattern shape icons (12x10 viewBox), shared with the popover list. */
  export const PATTERN_PATH: Record<string, string> = {
    sine: 'M1 9C3 9 3.5 1 6 1S9 9 11 9',
    triangle: 'M1 9L6 1L11 9',
    saw: 'M1 9L6 1V9L11 1',
    square: 'M1 9H3V1H8V9H11'
  };
  export const PATTERN_LABEL: Record<string, string> = { sine: 'Sine', triangle: 'Triangle', saw: 'Saw', square: 'Square' };

  /** Only one popover open at a time, across every pill. */
  let closeOpen: (() => void) | null = null;
</script>

<script lang="ts">
  /**
   * One value on the Now playing strip: pattern, blend, speed, offset, the
   * global offset or the profile. Scroll steps it (up = more, Shift = a
   * fifth of a step); click opens a small popover with the full control.
   * Every change goes through the backend, which clamps, applies, eases big
   * jumps and debounces the save.
   */
  import { onDestroy, tick } from 'svelte';
  import { get } from 'svelte/store';
  import { ChevronDown, X } from 'lucide-svelte';
  import {
    scriptSettings,
    nudgeScript,
    setScriptAxis,
    editScriptPreset,
    profileAction,
    formatSpeed,
    formatOffsetMs,
    PATTERN_KINDS,
    DEFAULT_AXIS_SETTINGS,
    type PatternKind,
    type PresetKind,
    type ScriptSettings
  } from '$lib/stores/scriptPlayer';

  type Kind = 'pattern' | 'profile' | 'blend' | 'speed' | 'offset' | 'goff';

  interface Props {
    kind: Kind;
    /** Axis name, or 'global' for the global offset and profile. */
    axis?: string;
    /** Current value from the status event (number, shape or profile name). */
    value: number | string;
    profiles?: { name: string; description: string }[];
    onOpenChange?: (open: boolean) => void;
    onOpenSettings?: () => void;
  }

  let { kind, axis = 'global', value, profiles = [], onOpenChange, onOpenSettings }: Props = $props();

  const TITLE: Record<Kind, string> = {
    pattern: 'pattern',
    profile: 'profile',
    blend: 'blend',
    speed: 'speed',
    offset: 'offset',
    goff: 'global offset'
  };
  const SMALL: Partial<Record<Kind, string>> = { blend: 'blend', speed: 'spd', offset: 'off', goff: 'global' };
  /** Fixed value widths (ch) so the pills never shift as values change. */
  const WIDTH: Partial<Record<Kind, number>> = { blend: 4, speed: 5, offset: 8, goff: 8 };
  const field = $derived(kind === 'goff' ? 'offset' : kind);
  const target = $derived(kind === 'goff' ? 'global' : axis);
  const numeric = $derived(kind === 'blend' || kind === 'speed' || kind === 'offset' || kind === 'goff');

  // A value we just set shows until the 5 Hz status event catches up.
  let local: number | string | null = $state(null);
  let localTimer: ReturnType<typeof setTimeout> | null = null;
  function hold(v: number | string | null) {
    if (v === null) return;
    local = v;
    if (localTimer) clearTimeout(localTimer);
    localTimer = setTimeout(() => (local = null), 600);
  }
  let shown = $derived(local ?? value);

  function readBack(s: ScriptSettings | null): number | string | null {
    if (!s) return null;
    if (kind === 'goff') return s.globalOffsetMs;
    if (kind === 'profile') return s.activeProfile;
    const a = s.axes[axis] ?? DEFAULT_AXIS_SETTINGS;
    if (kind === 'blend') return a.patternBlend;
    if (kind === 'speed') return a.patternSpeed;
    if (kind === 'offset') return a.offsetMs;
    return a.pattern;
  }

  let axisSettings = $derived($scriptSettings?.axes[axis] ?? DEFAULT_AXIS_SETTINGS);
  let step = $derived.by(() => {
    if (kind === 'blend') return axisSettings.blendStep;
    if (kind === 'speed') return axisSettings.speedStep;
    if (kind === 'offset') return axisSettings.offsetStepMs;
    if (kind === 'goff') return $scriptSettings?.globalOffsetStepMs ?? 10;
    return 0;
  });
  let presetKind = $derived<PresetKind>(kind === 'blend' ? 'blend' : kind === 'speed' ? 'speed' : 'offset');
  let presets = $derived.by(() => {
    const p = $scriptSettings?.presets;
    if (!p) return [] as number[];
    return presetKind === 'blend' ? p.blend : presetKind === 'speed' ? p.speed : p.offsetMs;
  });

  function fmt(v: number | string): string {
    if (typeof v === 'string') return kind === 'pattern' ? PATTERN_LABEL[v] ?? v : v;
    if (kind === 'blend') return `${Math.round(v * 100)}%`;
    if (kind === 'speed') return formatSpeed(Math.round(v * 100) / 100);
    return formatOffsetMs(v);
  }
  let stepText = $derived(numeric ? fmt(step).replace(/^[+±]/, '') : '');

  // ---- one command in flight per pill; wheel steps queue behind it ----
  let busy = false;
  let pendingSteps = 0;
  let pendingScale = 1;
  let wheelAcc = 0;

  async function stepOnce(dir: 1 | -1, scale: number) {
    if (kind === 'profile') {
      await profileAction(dir > 0 ? 'next' : 'prev');
    } else {
      await nudgeScript(target, field, dir > 0 ? 'up' : 'down', scale);
    }
    hold(readBack(get(scriptSettings)));
  }

  async function drain() {
    if (busy) return;
    busy = true;
    try {
      while (pendingSteps !== 0) {
        const dir = pendingSteps > 0 ? 1 : -1;
        pendingSteps -= dir;
        await stepOnce(dir, pendingScale);
      }
    } finally {
      busy = false;
    }
  }

  function queueStep(dir: 1 | -1, scale: number) {
    // Cycling a profile reloads behavior and saves at once: never queue more
    // than one. Values may queue a few (the backend debounces the save).
    const cap = kind === 'profile' ? 1 : 8;
    pendingSteps = Math.max(-cap, Math.min(cap, pendingSteps + dir));
    pendingScale = scale;
    bump();
    void drain();
  }

  function onWheel(e: WheelEvent) {
    e.preventDefault();
    // Shift+wheel arrives as horizontal scroll on Windows.
    const d = e.deltaY !== 0 ? e.deltaY : e.deltaX;
    if (d === 0) return;
    // Mouse wheels send ~100 px a notch; trackpads send many small deltas,
    // so accumulate those into notches.
    const notch = e.deltaMode !== 0 || Math.abs(d) >= 50;
    if (notch) {
      wheelAcc = 0;
      queueStep(d < 0 ? 1 : -1, e.shiftKey ? 0.2 : 1);
      return;
    }
    wheelAcc += d;
    if (Math.abs(wheelAcc) >= 50) {
      const dir = wheelAcc < 0 ? 1 : -1;
      wheelAcc = 0;
      queueStep(dir, e.shiftKey ? 0.2 : 1);
    }
  }

  let bumping = $state(false);
  function bump() {
    bumping = false;
    requestAnimationFrame(() => (bumping = true));
  }

  // ---- absolute sets (slider drag, chips): latest value wins ----
  let setBusy = false;
  let setNext: number | string | null = null;
  async function setValue(v: number | string) {
    hold(v);
    setNext = v;
    if (setBusy) return;
    setBusy = true;
    try {
      while (setNext !== null) {
        const next = setNext;
        setNext = null;
        await setScriptAxis(target, field as 'pattern' | 'blend' | 'speed' | 'offset', next as number | PatternKind);
      }
      hold(readBack(get(scriptSettings)));
    } finally {
      setBusy = false;
    }
  }

  async function reset() {
    await nudgeScript(target, field, 'reset');
    hold(readBack(get(scriptSettings)));
  }

  // ---- popover ----
  let open = $state(false);
  let btn: HTMLButtonElement = $state()!;
  let pop: HTMLDivElement | null = $state(null);
  let popPos = $state({ left: 0, top: 0 });

  function close() {
    if (!open) return;
    open = false;
    if (closeOpen === close) closeOpen = null;
    onOpenChange?.(false);
  }

  async function toggle() {
    if (open) return close();
    closeOpen?.();
    const r = btn.getBoundingClientRect();
    popPos = { left: Math.max(4, Math.min(r.left, window.innerWidth - 230)), top: r.bottom + 4 };
    open = true;
    closeOpen = close;
    onOpenChange?.(true);
    await tick();
    // Keep it on screen when the pill is near the bottom.
    if (pop) {
      const h = pop.getBoundingClientRect().height;
      if (popPos.top + h > window.innerHeight - 4) popPos = { ...popPos, top: Math.max(4, r.top - h - 4) };
    }
  }

  function onDocDown(e: MouseEvent) {
    const t = e.target as Node;
    if (pop?.contains(t) || btn?.contains(t)) return;
    close();
  }
  function onKey(e: KeyboardEvent) {
    if (e.key === 'Escape') close();
  }
  function onScroll(e: Event) {
    if (pop && e.target instanceof Node && pop.contains(e.target)) return;
    close();
  }
  $effect(() => {
    if (!open) return;
    document.addEventListener('mousedown', onDocDown, true);
    document.addEventListener('keydown', onKey);
    window.addEventListener('scroll', onScroll, true);
    window.addEventListener('resize', close);
    return () => {
      document.removeEventListener('mousedown', onDocDown, true);
      document.removeEventListener('keydown', onKey);
      window.removeEventListener('scroll', onScroll, true);
      window.removeEventListener('resize', close);
    };
  });

  function onPopWheel(e: WheelEvent) {
    if (!numeric) return;
    e.preventDefault();
    const d = e.deltaY !== 0 ? e.deltaY : e.deltaX;
    if (d !== 0) queueStep(d < 0 ? 1 : -1, e.shiftKey ? 0.2 : 1);
  }

  // Non-passive, so preventDefault keeps the page from scrolling.
  $effect(() => {
    if (!btn) return;
    btn.addEventListener('wheel', onWheel, { passive: false });
    return () => btn.removeEventListener('wheel', onWheel);
  });
  $effect(() => {
    const el = pop;
    if (!el) return;
    el.addEventListener('wheel', onPopWheel, { passive: false });
    return () => el.removeEventListener('wheel', onPopWheel);
  });

  onDestroy(() => {
    close();
    if (localTimer) clearTimeout(localTimer);
  });

  function sameValue(a: number, b: number | string) {
    return typeof b === 'number' && Math.abs(a - b) < 1e-6;
  }

  // Blend slider: shown value follows the drag; the backend applies every
  // step at once and debounces the save.
  function onBlendInput(e: Event) {
    const pct = Number((e.currentTarget as HTMLInputElement).value);
    void setValue(pct / 100);
  }

  function openSettings() {
    close();
    onOpenSettings?.();
  }

  let pillTitle = $derived.by(() => {
    if (kind === 'pattern') return `${axis} pattern: ${fmt(shown)}. Scroll to cycle, click for the list.`;
    if (kind === 'profile') return `Behavior profile: ${shown}. Scroll to cycle, click for the list.`;
    const what =
      kind === 'blend'
        ? `${axis} pattern blend (0% script only, 100% pattern only)`
        : kind === 'speed'
          ? `${axis} pattern speed (1x is one cycle every 4 s)`
          : kind === 'offset'
            ? `${axis} time offset, added to the global offset (plus plays later)`
            : 'Global time offset for every script (plus plays later)';
    return `${what}. Scroll to change (step ${stepText}, Shift for a fifth), click for more.`;
  });
</script>

<button
  bind:this={btn}
  type="button"
  class="pill"
  class:hot={kind === 'blend' && typeof shown === 'number' && shown > 0}
  class:bump={bumping}
  class:open
  title={pillTitle}
  data-testid="np-pill-{kind}-{axis}"
  onclick={toggle}
  onanimationend={() => (bumping = false)}
>
  {#if SMALL[kind]}<small>{SMALL[kind]}</small>{/if}
  {#if kind === 'pattern'}
    <svg viewBox="0 0 12 10" width="16" height="12" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round" class="shape">
      <path d={PATTERN_PATH[String(shown)] ?? PATTERN_PATH.sine} />
    </svg>
    <ChevronDown class="h-2.5 w-2.5 opacity-60" />
  {:else if kind === 'profile'}
    <span class="truncate max-w-[9rem]">{shown}</span>
    <ChevronDown class="h-2.5 w-2.5 opacity-60 shrink-0" />
  {:else}
    <span class="val" style="min-width: {WIDTH[kind]}ch">{fmt(shown)}</span>
  {/if}
</button>

{#if open}
  <div
    bind:this={pop}
    class="pop"
    style="left: {popPos.left}px; top: {popPos.top}px"
    data-testid="np-pop-{kind}-{axis}"
  >
    <div class="ttl">{kind === 'goff' || kind === 'profile' ? '' : `${axis} `}{TITLE[kind]}</div>

    {#if kind === 'pattern'}
      {#each PATTERN_KINDS as k (k)}
        <button
          type="button"
          class="opt"
          class:sel={k === shown}
          onclick={() => {
            void setValue(k);
            close();
          }}
        >
          <svg viewBox="0 0 12 10" width="16" height="12" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round">
            <path d={PATTERN_PATH[k]} />
          </svg>
          {PATTERN_LABEL[k]}
        </button>
      {/each}
    {:else if kind === 'profile'}
      {#each profiles as p (p.name)}
        <button
          type="button"
          class="opt"
          class:sel={p.name === shown}
          title={p.description}
          onclick={async () => {
            hold(p.name);
            close();
            await profileAction('select', p.name);
          }}
        >
          <span class="w-3 text-center">{p.name === shown ? '●' : '○'}</span>
          {p.name}
        </button>
      {/each}
      <div class="foot">
        <span>scroll the pill to cycle</span>
        <button type="button" class="link" onclick={openSettings}>manage…</button>
      </div>
    {:else}
      {#if kind === 'blend'}
        <div class="stp">
          <input
            type="range"
            min="0"
            max="100"
            step="1"
            value={Math.round(Number(shown) * 100)}
            oninput={onBlendInput}
            aria-label="{axis} blend"
          />
          <span class="bigval">{fmt(shown)}</span>
        </div>
        <div class="foot"><span>0% script · 100% pattern</span></div>
        <div class="stp">
          <button type="button" class="b" title="Less pattern" onclick={(e) => queueStep(-1, e.shiftKey ? 0.2 : 1)}>−</button>
          <button type="button" class="b" title="More pattern" onclick={(e) => queueStep(1, e.shiftKey ? 0.2 : 1)}>+</button>
          <button type="button" class="b" title="Back to 0% (script only); eases" onclick={reset}>0%</button>
        </div>
      {:else}
        <div class="stp">
          <button type="button" class="b" title="Step down (Shift: a fifth)" onclick={(e) => queueStep(-1, e.shiftKey ? 0.2 : 1)}>−</button>
          <span class="bigval">{fmt(shown)}</span>
          <button type="button" class="b" title="Step up (Shift: a fifth)" onclick={(e) => queueStep(1, e.shiftKey ? 0.2 : 1)}>+</button>
          <button type="button" class="b" title="Reset to {kind === 'speed' ? '1x' : '0 ms'}" onclick={reset}>↺</button>
        </div>
      {/if}

      <div class="ttl mt-2"><span>presets</span><span class="normal-case">right-click or × to remove</span></div>
      <div class="chips">
        {#each presets as v (v)}
          <span class="pre">
            <button
              type="button"
              class="b"
              class:sel={sameValue(v, shown)}
              onclick={() => setValue(v)}
              oncontextmenu={(e) => {
                e.preventDefault();
                void editScriptPreset(presetKind, 'remove', v);
              }}
            >{fmt(v)}</button>
            <button
              type="button"
              class="rm"
              title="Remove this preset"
              aria-label="Remove preset {fmt(v)}"
              onclick={() => editScriptPreset(presetKind, 'remove', v)}
            ><X class="h-2 w-2" /></button>
          </span>
        {/each}
        {#if typeof shown === 'number' && !presets.some((p) => sameValue(p, shown))}
          <button
            type="button"
            class="b"
            title="Save the current value as a preset"
            onclick={() => editScriptPreset(presetKind, 'add', Number(shown))}
          >+ {fmt(shown)}</button>
        {/if}
      </div>
      <div class="foot">
        <span>step {stepText} · Shift = fine</span>
        <button type="button" class="link" onclick={openSettings}>change step</button>
      </div>
    {/if}
  </div>
{/if}

<style>
  .pill {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    border: 1px solid hsl(240 8% 20%);
    background: hsl(240 10% 10% / 0.85);
    border-radius: 999px;
    padding: 0 7px;
    height: 18px;
    cursor: ns-resize;
    white-space: nowrap;
    color: hsl(0 0% 92%);
    font-size: 11px;
    line-height: 1;
    transition: border-color 0.1s, background 0.1s;
  }
  .pill:hover,
  .pill.open {
    border-color: hsl(var(--primary));
    background: hsl(262 30% 18% / 0.95);
  }
  .pill.hot {
    color: hsl(var(--primary));
  }
  .pill small {
    color: hsl(240 5% 60%);
    margin-right: 3px;
    text-transform: uppercase;
    font-size: 9px;
    letter-spacing: 0.04em;
  }
  .pill .val {
    display: inline-block;
    text-align: center;
    font-family: ui-monospace, Consolas, monospace;
    font-variant-numeric: tabular-nums;
  }
  .pill.bump {
    animation: bump 0.18s;
  }
  @keyframes bump {
    50% {
      transform: scale(1.08);
    }
  }
  .shape {
    display: inline-block;
  }
  .pop {
    position: fixed;
    z-index: 60;
    background: hsl(240 10% 13%);
    border: 1px solid hsl(240 8% 20%);
    border-radius: 8px;
    padding: 8px;
    box-shadow: 0 8px 24px #0008;
    min-width: 170px;
    max-width: 220px;
    font-size: 12px;
    color: hsl(0 0% 92%);
  }
  .pop input[type='range'] {
    width: 130px;
    accent-color: hsl(var(--primary));
  }
  .opt {
    display: flex;
    width: 100%;
    gap: 8px;
    align-items: center;
    padding: 4px 6px;
    border-radius: 5px;
    text-align: left;
  }
  .opt:hover {
    background: hsl(240 10% 18%);
  }
  .opt.sel {
    color: hsl(var(--primary));
  }
  .ttl {
    font-size: 10px;
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: hsl(240 5% 60%);
    margin-bottom: 6px;
    display: flex;
    justify-content: space-between;
    gap: 6px;
  }
  .stp {
    display: flex;
    align-items: center;
    gap: 4px;
    margin: 4px 0;
  }
  .b {
    border: 1px solid hsl(240 8% 20%);
    background: hsl(240 10% 16%);
    color: hsl(0 0% 92%);
    border-radius: 5px;
    padding: 1px 7px;
    font-size: 11px;
    font-variant-numeric: tabular-nums;
  }
  .b:hover {
    border-color: hsl(var(--primary));
  }
  .b.sel {
    border-color: hsl(var(--primary));
    color: hsl(var(--primary));
  }
  .bigval {
    min-width: 62px;
    text-align: center;
    font-family: ui-monospace, Consolas, monospace;
    font-variant-numeric: tabular-nums;
    font-size: 13px;
  }
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    margin-top: 2px;
  }
  .pre {
    position: relative;
    display: inline-flex;
  }
  .rm {
    display: none;
    position: absolute;
    top: -6px;
    right: -5px;
    width: 12px;
    height: 12px;
    align-items: center;
    justify-content: center;
    border-radius: 50%;
    background: hsl(0 60% 45%);
    color: #fff;
  }
  .pre:hover .rm {
    display: inline-flex;
  }
  .foot {
    display: flex;
    justify-content: space-between;
    gap: 6px;
    margin-top: 6px;
    font-size: 10px;
    color: hsl(240 5% 60%);
  }
  .link {
    color: hsl(var(--primary));
  }
  .link:hover {
    text-decoration: underline;
  }
</style>
