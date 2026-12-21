<script lang="ts">
  import { Film, Minus, Plus, RotateCcw } from 'lucide-svelte';
  import { channelA, channelB } from '$lib/stores/channels';
  import {
    scriptStatus,
    nudgeScript,
    formatOffset,
    formatClock,
    SCRIPT_AXES,
    type ScriptAxisStatus
  } from '$lib/stores/scriptPlayer';

  const PLAYER_LABEL: Record<string, string> = { vlc: 'VLC', deovr: 'DeoVR', off: 'Off' };
  const PATTERN_LABEL: Record<string, string> = { sine: 'Sine', triangle: 'Triangle', saw: 'Saw', square: 'Square' };

  let status = $derived($scriptStatus);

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
        <span class="shrink-0 font-mono text-muted-foreground">
          {formatClock(status.positionMs)} / {formatClock(status.durationMs)}
        </span>
        {#if !status.playing}
          <span class="shrink-0 text-muted-foreground">paused</span>
        {/if}
        {#if status.rate !== 1}
          <span class="shrink-0 font-mono text-muted-foreground">{status.rate.toFixed(2)}x</span>
        {/if}
      {/if}
      <span class="ml-auto flex items-center gap-1.5 shrink-0" title={status.linkDetail ?? ''}>
        <span class="h-2 w-2 rounded-full {linkTone}"></span>
        <span class="text-muted-foreground">{linkText}</span>
      </span>
      {#if active}
        <span class="flex items-center gap-0.5 shrink-0 pl-2 border-l border-border">
          <span class="text-muted-foreground mr-1">Offset</span>
          <button class="p-0.5 rounded hover:bg-muted" title="Global offset earlier" onclick={() => nudgeScript('global', 'offset', 'down')}>
            <Minus class="h-3 w-3" />
          </button>
          <span class="font-mono w-14 text-center">{formatOffset(status.globalOffsetMs)}</span>
          <button class="p-0.5 rounded hover:bg-muted" title="Global offset later" onclick={() => nudgeScript('global', 'offset', 'up')}>
            <Plus class="h-3 w-3" />
          </button>
          <button class="p-0.5 rounded hover:bg-muted" title="Reset global offset" onclick={() => nudgeScript('global', 'offset', 'reset')}>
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
      {#each rows as row (row.axis)}
        <div class="flex items-center gap-2 min-w-0 {row.linked ? '' : 'opacity-60'}" data-testid="now-playing-axis-{row.axis}">
          <span class="font-mono w-6 shrink-0">{row.axis}</span>
          {#if row.owned && row.script}
            <span class="shrink-0 rounded px-1.5 py-0.5 bg-primary/15 text-primary">Script</span>
            <span class="truncate text-muted-foreground" title={row.script ?? ''}>{row.script}</span>
          {:else if row.script}
            <span class="shrink-0 rounded px-1.5 py-0.5 bg-muted text-muted-foreground">Script (idle)</span>
            <span class="truncate text-muted-foreground" title={row.script}>{row.script}</span>
          {:else if row.owned}
            <span class="shrink-0 rounded px-1.5 py-0.5 bg-primary/15 text-primary">Pattern</span>
          {:else}
            <span class="shrink-0 rounded px-1.5 py-0.5 bg-muted text-muted-foreground">T-Code</span>
            <span class="truncate text-muted-foreground">no script for this axis</span>
          {/if}
          {#if !row.linked}
            <span class="shrink-0 text-muted-foreground">(no channel linked)</span>
          {/if}
          <span class="ml-auto flex items-center gap-0.5 shrink-0">
            <!-- Pattern: shape, blend, speed -->
            <button
              class="px-1.5 py-0.5 rounded hover:bg-muted text-muted-foreground w-16 text-center"
              title="{row.axis} pattern shape (click to cycle)"
              onclick={() => nudgeScript(row.axis, 'pattern', 'up')}
            >{PATTERN_LABEL[row.pattern]}</button>
            <button class="p-0.5 rounded hover:bg-muted" title="{row.axis} less pattern" onclick={() => nudgeScript(row.axis, 'blend', 'down')}>
              <Minus class="h-3 w-3" />
            </button>
            <span class="font-mono w-10 text-center {row.patternBlend > 0 ? 'text-primary' : ''}" title="Pattern blend">
              {Math.round(row.patternBlend * 100)}%
            </span>
            <button class="p-0.5 rounded hover:bg-muted" title="{row.axis} more pattern" onclick={() => nudgeScript(row.axis, 'blend', 'up')}>
              <Plus class="h-3 w-3" />
            </button>
            <button class="p-0.5 rounded hover:bg-muted" title="{row.axis} pattern slower" onclick={() => nudgeScript(row.axis, 'speed', 'down')}>
              <Minus class="h-3 w-3" />
            </button>
            <span class="font-mono w-12 text-center" title="Pattern speed (cycles per second)">{row.patternSpeedHz.toFixed(2)}Hz</span>
            <button class="p-0.5 rounded hover:bg-muted" title="{row.axis} pattern faster" onclick={() => nudgeScript(row.axis, 'speed', 'up')}>
              <Plus class="h-3 w-3" />
            </button>
            <span class="w-2 border-r border-border h-4 mr-1"></span>
            {#if row.value !== null}
              <span class="w-16 h-1.5 rounded bg-muted overflow-hidden mr-2" title="Script output">
                <span class="block h-full bg-primary" style="width: {Math.round(row.value * 100)}%"></span>
              </span>
            {/if}
            <button class="p-0.5 rounded hover:bg-muted" title="{row.axis} offset earlier" onclick={() => nudgeScript(row.axis, 'offset', 'down')}>
              <Minus class="h-3 w-3" />
            </button>
            <span class="font-mono w-14 text-center">{formatOffset(row.offsetMs)}</span>
            <button class="p-0.5 rounded hover:bg-muted" title="{row.axis} offset later" onclick={() => nudgeScript(row.axis, 'offset', 'up')}>
              <Plus class="h-3 w-3" />
            </button>
            <button class="p-0.5 rounded hover:bg-muted" title="Reset {row.axis} offset" onclick={() => nudgeScript(row.axis, 'offset', 'reset')}>
              <RotateCcw class="h-3 w-3" />
            </button>
          </span>
        </div>
      {/each}
    {/if}
  </div>
{/if}
