<script lang="ts">
  import { Film, Minus, Plus, RotateCcw, ChevronUp, ChevronDown } from 'lucide-svelte';
  import { channelA, channelB } from '$lib/stores/channels';
  import ScriptTraceGraph, { TRACE_COLORS } from './ScriptTraceGraph.svelte';
  import {
    scriptStatus,
    scriptSettings,
    setTraceHeight,
    TRACE_HEIGHT_MIN,
    TRACE_HEIGHT_MAX,
    nudgeScript,
    profileAction,
    formatOffset,
    formatClock,
    formatSpeed,
    SCRIPT_AXES,
    type ScriptAxisStatus
  } from '$lib/stores/scriptPlayer';

  const PLAYER_LABEL: Record<string, string> = { vlc: 'VLC', deovr: 'DeoVR', off: 'Off' };
  const PATTERN_LABEL: Record<string, string> = { sine: 'Sine', triangle: 'Triangle', saw: 'Saw', square: 'Square' };

  let status = $derived($scriptStatus);

  /** Wave height: follows the saved setting, moves locally while dragging. */
  let dragHeight: number | null = $state(null);
  let traceHeight = $derived(dragHeight ?? $scriptSettings?.traceHeightPx ?? 40);
  let heightSaveTimer: ReturnType<typeof setTimeout> | null = null;
  function onHeightInput(e: Event) {
    const v = Number((e.currentTarget as HTMLInputElement).value);
    dragHeight = v;
    // Debounce the save; the backend persists it.
    if (heightSaveTimer) clearTimeout(heightSaveTimer);
    heightSaveTimer = setTimeout(async () => {
      await setTraceHeight(v);
      dragHeight = null;
    }, 250);
  }

  /** T-Code axes any channel parameter is linked to. */
  let linkedAxes = $derived.by(() => {
    const set = new Set<string>();
    for (const ch of [$channelA, $channelB]) {
      for (const src of [ch.frequencySource, ch.frequencyBalanceSource, ch.intensityBalanceSource, ch.intensitySource]) {
        if (src?.type === 'linked' && src.sourceAxis) set.add(src.sourceAxis.toUpperCase());
      }
    }
    return set;
  });

  /** Rows: every linked axis, plus any axis a script loaded for (flagged). */
  let rows = $derived.by(() => {
    if (!status) return [] as (ScriptAxisStatus & { linked: boolean })[];
    return status.axes
      .filter((a) => linkedAxes.has(a.axis) || a.script !== null || a.patternBlend > 0)
      .filter((a) => (SCRIPT_AXES as readonly string[]).includes(a.axis))
      .map((a) => ({ ...a, linked: linkedAxes.has(a.axis) }));
  });

  let active = $derived(!!status && status.player !== 'off' && status.media !== null);

  let profileDescription = $derived(
    status?.profiles.find((p) => p.name === status?.activeProfile)?.description ?? ''
  );

  let linkTone = $derived.by(() => {
    if (!status) return 'bg-muted-foreground';
    if (status.link === 'connected') return status.stale ? 'bg-amber-500' : 'bg-green-500';
    if (status.link === 'connecting') return 'bg-amber-500';
    if (status.link === 'error') return 'bg-destructive';
    return 'bg-muted-foreground';
  });

  let linkText = $derived.by(() => {
    if (!status) return '';
    const name = PLAYER_LABEL[status.player] ?? status.player;
    if (status.link === 'connected') return status.stale ? `${name}: no updates` : name;
    if (status.link === 'connecting') return `${name}: connecting`;
    if (status.link === 'error') return `${name}: not connected`;
    return name;
  });

  const btn = 'p-0.5 rounded hover:bg-muted';
  const label = 'text-[10px] uppercase tracking-wide text-muted-foreground';
</script>

{#if status && status.player !== 'off'}
  <div
    data-testid="now-playing"
    class="rounded-md border border-border bg-card/60 px-3 py-2 text-xs space-y-1.5"
  >
    <div class="flex items-center gap-2 min-w-0">
      <Film class="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
      <span class="truncate font-medium {active ? 'text-foreground' : 'text-muted-foreground'}" title={status.media ?? ''}>
        {active ? status.media : 'Nothing playing'}
      </span>
      {#if active}
        <span class="shrink-0 font-mono text-muted-foreground" title="Position (inferred between player updates) / length">
          {formatClock(status.positionMs)} / {formatClock(status.durationMs)}
        </span>
        {#if !status.playing}
          <span class="shrink-0 text-muted-foreground">paused</span>
        {/if}
        {#if status.rate !== 1}
          <span class="shrink-0 font-mono text-muted-foreground" title="Playback rate">{status.rate.toFixed(2)}x</span>
        {/if}
      {/if}
      <span class="ml-auto flex items-center gap-1.5 shrink-0" title={status.linkDetail ?? ''}>
        <span class="h-2 w-2 rounded-full {linkTone}"></span>
        <span class="text-muted-foreground">{linkText}</span>
      </span>
    </div>

    <div class="flex items-center gap-2 min-w-0 flex-wrap">
      {#if status.profiles.length > 0}
        <label class="flex items-center gap-1 shrink-0" title={profileDescription}>
          <span class={label}>Profile</span>
          <select
            data-testid="now-playing-profile"
            class="px-1.5 py-0.5 text-xs bg-muted rounded border border-border"
            value={status.activeProfile}
            onchange={(e) => profileAction('select', (e.currentTarget as HTMLSelectElement).value)}
          >
            {#each status.profiles as p (p.name)}
              <option value={p.name} title={p.description}>{p.name}</option>
            {/each}
          </select>
        </label>
      {/if}
      {#if active}
        <span
          class="ml-auto flex items-center gap-0.5 shrink-0"
          title="Global time offset: shifts every script. Plus plays the scripts later, minus earlier."
        >
          <span class="{label} mr-1">Global offset</span>
          <button class={btn} title="Global offset earlier (scripts play sooner)" onclick={() => nudgeScript('global', 'offset', 'down')}>
            <Minus class="h-3 w-3" />
          </button>
          <span class="font-mono w-14 text-center">{formatOffset(status.globalOffsetMs)}</span>
          <button class={btn} title="Global offset later (scripts play later)" onclick={() => nudgeScript('global', 'offset', 'up')}>
            <Plus class="h-3 w-3" />
          </button>
          <button class={btn} title="Reset the global offset to 0" onclick={() => nudgeScript('global', 'offset', 'reset')}>
            <RotateCcw class="h-3 w-3" />
          </button>
        </span>
      {/if}
    </div>

    {#if active}
      {#if status.loadErrors.length > 0}
        <div class="text-destructive truncate" title={status.loadErrors.join('\n')}>
          {status.loadErrors.length} script{status.loadErrors.length === 1 ? '' : 's'} failed to load: {status.loadErrors[0]}
        </div>
      {/if}
      {#if rows.length > 0}
        <div class="flex items-center gap-2 {label}" aria-hidden="true">
          <span class="w-6 shrink-0">Axis</span>
          <span class="flex-1">Source</span>
          <span class="w-[4.5rem] text-center">Pattern</span>
          <span class="w-[4.75rem] text-center">Blend</span>
          <span class="w-[4.75rem] text-center">Speed</span>
          <span class="w-[6.5rem] text-center">Offset</span>
        </div>
      {/if}
      {#each rows as row (row.axis)}
        <div class="space-y-1 {row.linked ? '' : 'opacity-60'}">
        <div class="flex items-center gap-2 min-w-0" data-testid="now-playing-axis-{row.axis}">
          <span class="font-mono w-6 shrink-0">{row.axis}</span>
          <span class="flex-1 flex items-center gap-2 min-w-0 overflow-hidden">
            {#if row.owned && row.script}
              <span class="shrink-0 rounded px-1.5 py-0.5 bg-primary/15 text-primary" title="The script drives this axis; WebSocket T-Code for it is ignored">Script</span>
              <span class="truncate text-muted-foreground" title={row.script ?? ''}>{row.script}</span>
            {:else if row.script}
              <span class="shrink-0 rounded px-1.5 py-0.5 bg-muted text-muted-foreground" title="A script is loaded but not driving (paused or not connected)">Script (idle)</span>
              <span class="truncate text-muted-foreground" title={row.script}>{row.script}</span>
            {:else if row.owned}
              <span class="shrink-0 rounded px-1.5 py-0.5 bg-primary/15 text-primary" title="No script for this axis: the pattern alone drives it, scaled by the blend">Pattern</span>
            {:else}
              <span class="shrink-0 rounded px-1.5 py-0.5 bg-muted text-muted-foreground" title="WebSocket T-Code still drives this axis">T-Code</span>
              <span class="truncate text-muted-foreground">no script for this axis</span>
            {/if}
            {#if !row.linked}
              <span class="min-w-[2.5rem] truncate text-muted-foreground" title="No channel parameter is linked to this axis, so it has no effect">(no channel linked)</span>
            {/if}
          </span>

          <!-- Pattern shape: up/down cycles through the shapes -->
          <span class="flex items-center shrink-0 w-[4.5rem]" title="{row.axis} pattern shape. Up and down cycle through sine, triangle, saw and square.">
            <span class="w-12 text-center">{PATTERN_LABEL[row.pattern]}</span>
            <span class="flex flex-col">
              <button class="rounded hover:bg-muted leading-none" title="{row.axis}: next pattern shape" aria-label="{row.axis} next pattern" onclick={() => nudgeScript(row.axis, 'pattern', 'up')}>
                <ChevronUp class="h-3 w-3" />
              </button>
              <button class="rounded hover:bg-muted leading-none" title="{row.axis}: previous pattern shape" aria-label="{row.axis} previous pattern" onclick={() => nudgeScript(row.axis, 'pattern', 'down')}>
                <ChevronDown class="h-3 w-3" />
              </button>
            </span>
          </span>

          <!-- Blend: how much of the pattern is mixed into the script -->
          <span class="flex items-center shrink-0 w-[4.75rem]" title="{row.axis} pattern blend. 0% is the script alone, 100% is the pattern alone.">
            <span class="font-mono w-10 text-center {row.patternBlend > 0 ? 'text-primary' : ''}">{Math.round(row.patternBlend * 100)}%</span>
            <span class="flex flex-col">
              <button class="rounded hover:bg-muted leading-none" title="{row.axis}: more pattern" aria-label="{row.axis} blend up" onclick={() => nudgeScript(row.axis, 'blend', 'up')}>
                <ChevronUp class="h-3 w-3" />
              </button>
              <button class="rounded hover:bg-muted leading-none" title="{row.axis}: less pattern" aria-label="{row.axis} blend down" onclick={() => nudgeScript(row.axis, 'blend', 'down')}>
                <ChevronDown class="h-3 w-3" />
              </button>
            </span>
            <button class={btn} title="{row.axis}: blend back to 0% (script only)" aria-label="{row.axis} reset blend" onclick={() => nudgeScript(row.axis, 'blend', 'reset')}>
              <RotateCcw class="h-3 w-3" />
            </button>
          </span>

          <!-- Speed: MFP-style multiplier, 1x = one cycle every 4 s -->
          <span class="flex items-center shrink-0 w-[4.75rem]" title="{row.axis} pattern speed, as in MultiFunPlayer: 1x is one cycle every 4 s, 16x is 4 cycles a second.">
            <span class="font-mono w-10 text-center">{formatSpeed(row.patternSpeed)}</span>
            <span class="flex flex-col">
              <button class="rounded hover:bg-muted leading-none" title="{row.axis}: pattern faster" aria-label="{row.axis} speed up" onclick={() => nudgeScript(row.axis, 'speed', 'up')}>
                <ChevronUp class="h-3 w-3" />
              </button>
              <button class="rounded hover:bg-muted leading-none" title="{row.axis}: pattern slower" aria-label="{row.axis} speed down" onclick={() => nudgeScript(row.axis, 'speed', 'down')}>
                <ChevronDown class="h-3 w-3" />
              </button>
            </span>
          </span>

          <!-- Time offset for this axis -->
          <span class="flex items-center gap-0.5 shrink-0 w-[6.5rem]" title="{row.axis} time offset, added to the global offset. Plus plays this axis's script later, minus earlier.">
            <button class={btn} title="{row.axis} offset earlier (script plays sooner)" aria-label="{row.axis} offset earlier" onclick={() => nudgeScript(row.axis, 'offset', 'down')}>
              <Minus class="h-3 w-3" />
            </button>
            <span class="font-mono w-12 text-center">{formatOffset(row.offsetMs)}</span>
            <button class={btn} title="{row.axis} offset later (script plays later)" aria-label="{row.axis} offset later" onclick={() => nudgeScript(row.axis, 'offset', 'up')}>
              <Plus class="h-3 w-3" />
            </button>
            <button class={btn} title="Reset the {row.axis} offset to 0" aria-label="{row.axis} reset offset" onclick={() => nudgeScript(row.axis, 'offset', 'reset')}>
              <RotateCcw class="h-3 w-3" />
            </button>
          </span>
        </div>
        {#if row.owned || row.script}
          <div class="pl-8">
            <ScriptTraceGraph axis={row.axis} height={traceHeight} />
          </div>
        {/if}
        </div>
      {/each}
      {#if rows.some((r) => r.owned || r.script)}
        <div class="flex items-center gap-3 pl-8 flex-wrap {label}" data-testid="now-playing-trace-legend">
          <span class="flex items-center gap-1"><span class="inline-block w-3 h-0.5 rounded" style="background: {TRACE_COLORS.script}"></span>Script</span>
          <span class="flex items-center gap-1" title="Faint while its blend is 0%: it shows what would be mixed in"><span class="inline-block w-3 h-0.5 rounded" style="background: {TRACE_COLORS.pattern}"></span>Pattern</span>
          <span class="flex items-center gap-1"><span class="inline-block w-3 h-[3px] rounded" style="background: {TRACE_COLORS.out}"></span>Output</span>
          <label class="ml-auto flex items-center gap-1.5" title="Height of each axis's wave">
            <span>Wave height</span>
            <input
              type="range"
              min={TRACE_HEIGHT_MIN}
              max={TRACE_HEIGHT_MAX}
              step="4"
              value={traceHeight}
              oninput={onHeightInput}
              class="w-20 h-1 cursor-pointer accent-primary"
              data-testid="now-playing-wave-height"
            />
            <span class="font-mono w-9 normal-case">{traceHeight}px</span>
          </label>
        </div>
      {/if}
    {/if}
  </div>
{/if}
