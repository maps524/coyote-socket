<script lang="ts">
  import { Film, FileText, AudioWaveform, Plug } from 'lucide-svelte';
  import { channelA, channelB } from '$lib/stores/channels';
  import ScriptTraceGraph, { TRACE_COLORS } from './ScriptTraceGraph.svelte';
  import ScriptValuePill from './ScriptValuePill.svelte';
  import {
    scriptStatus,
    scriptSettings,
    setTraceHeight,
    TRACE_HEIGHT_MIN,
    TRACE_HEIGHT_MAX,
    formatClock,
    SCRIPT_AXES,
    type ScriptAxisStatus
  } from '$lib/stores/scriptPlayer';

  const PLAYER_LABEL: Record<string, string> = { vlc: 'VLC', deovr: 'DeoVR', off: 'Off' };

  interface Props {
    /** Open Settings at a tab (the dropdowns link to Settings → Scripts). */
    onOpenSettings?: (tab: string) => void;
  }
  let { onOpenSettings }: Props = $props();
  const openScripts = () => onOpenSettings?.('scripts');

  let status = $derived($scriptStatus);

  /** Axis whose dropdown is open: its pills stay bright. */
  let openAxis: string | null = $state(null);
  function keep(axis: string) {
    return (o: boolean) => {
      if (o) openAxis = axis;
      else if (openAxis === axis) openAxis = null;
    };
  }

  type Row = ScriptAxisStatus & { linked: boolean };
  /** The source icon and its tooltip. */
  function source(row: Row): { kind: 'script' | 'pattern' | 'tcode'; active: boolean; title: string } {
    const nolink = row.linked ? '' : '\nNo channel parameter is linked to this axis, so it has no effect.';
    if (row.owned && row.script)
      return { kind: 'script', active: true, title: `Script: ${row.script}\nThe script drives this axis; WebSocket T-Code for it is ignored.${nolink}` };
    if (row.script)
      return { kind: 'script', active: false, title: `Script (idle): ${row.script}\nLoaded but not driving (paused or not connected).${nolink}` };
    if (row.owned)
      return { kind: 'pattern', active: true, title: `Pattern only\nNo script for this axis: the pattern alone drives it, scaled by the blend.${nolink}` };
    return { kind: 'tcode', active: false, title: `T-Code\nNo script for this axis; WebSocket T-Code still drives it. Raise the blend to start a pattern.${nolink}` };
  }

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
    if (!status) return [] as Row[];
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
        <span class="shrink-0 font-mono tabular-nums text-muted-foreground" title="Position (inferred between player updates) / length">
          {formatClock(status.positionMs)} / {formatClock(status.durationMs)}
        </span>
        {#if !status.playing}
          <span class="shrink-0 text-muted-foreground">paused</span>
        {/if}
        {#if status.rate !== 1}
          <span class="shrink-0 font-mono text-muted-foreground" title="Playback rate">{status.rate.toFixed(2)}x</span>
        {/if}
      {/if}
      <span class="ml-auto flex items-center gap-1.5 shrink-0" data-testid="now-playing-header-pills">
        {#if status.profiles.length > 0}
          <span class={label}>Profile</span>
          <ScriptValuePill
            kind="profile"
            value={status.activeProfile}
            profiles={status.profiles}
            onOpenSettings={openScripts}
          />
        {/if}
        {#if active}
          <ScriptValuePill kind="goff" value={status.globalOffsetMs} onOpenSettings={openScripts} />
        {/if}
        <span class="flex items-center gap-1.5" title={status.linkDetail ?? ''}>
          <span class="h-2 w-2 rounded-full {linkTone}"></span>
          <span class="text-muted-foreground">{linkText}</span>
        </span>
      </span>
    </div>

    {#if active}
      {#if status.loadErrors.length > 0}
        <div class="text-destructive truncate" title={status.loadErrors.join('\n')}>
          {status.loadErrors.length} script{status.loadErrors.length === 1 ? '' : 's'} failed to load: {status.loadErrors[0]}
        </div>
      {/if}
      {#each rows as row (row.axis)}
        {@const src = source(row)}
        {@const wave = row.owned || !!row.script}
        <div class="wrap {row.linked ? '' : 'opacity-60'}" data-testid="now-playing-axis-{row.axis}">
          {#if wave}
            <ScriptTraceGraph axis={row.axis} height={traceHeight} />
          {/if}
          <div class="overlay {wave ? 'absolute left-1.5 top-1' : 'py-0.5'}" class:keep={openAxis === row.axis}>
            <span class="ax">{row.axis}</span>
            <span
              class="ico {src.active ? 'text-primary' : 'text-muted-foreground'}"
              title={src.title}
              data-testid="now-playing-source-{row.axis}"
              data-source={src.kind}
            >
              {#if src.kind === 'script'}
                <FileText class="h-3.5 w-3.5" />
              {:else if src.kind === 'pattern'}
                <AudioWaveform class="h-3.5 w-3.5" />
              {:else}
                <Plug class="h-3.5 w-3.5" />
              {/if}
            </span>
            <ScriptValuePill kind="pattern" axis={row.axis} value={row.pattern} onOpenChange={keep(row.axis)} onOpenSettings={openScripts} />
            <ScriptValuePill kind="blend" axis={row.axis} value={row.patternBlend} onOpenChange={keep(row.axis)} onOpenSettings={openScripts} />
            <ScriptValuePill kind="speed" axis={row.axis} value={row.patternSpeed} onOpenChange={keep(row.axis)} onOpenSettings={openScripts} />
            <ScriptValuePill kind="offset" axis={row.axis} value={row.offsetMs} onOpenChange={keep(row.axis)} onOpenSettings={openScripts} />
          </div>
        </div>
      {/each}
      {#if rows.length > 0}
        <div class="flex items-center gap-3 flex-wrap {label}" data-testid="now-playing-trace-legend">
          <span class="flex items-center gap-1"><span class="inline-block w-3 h-0.5 rounded" style="background: {TRACE_COLORS.script}"></span>Script</span>
          <span class="flex items-center gap-1" title="Faint while its blend is 0%: it shows what would be mixed in"><span class="inline-block w-3 h-0.5 rounded" style="background: {TRACE_COLORS.pattern}"></span>Pattern</span>
          <span class="flex items-center gap-1"><span class="inline-block w-3 h-[3px] rounded" style="background: {TRACE_COLORS.out}"></span>Output</span>
          <span class="flex items-center gap-1" title="Right of the now line: what the next second is predicted to be">┆ dashed = coming up</span>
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

<style>
  .wrap {
    position: relative;
  }
  .overlay {
    display: flex;
    gap: 4px;
    align-items: center;
    flex-wrap: wrap;
    opacity: 0.35;
    transition: opacity 0.15s;
  }
  .wrap:hover .overlay,
  .overlay.keep {
    opacity: 1;
  }
  .ax {
    font-family: ui-monospace, Consolas, monospace;
    font-weight: 600;
    background: hsl(240 10% 10% / 0.85);
    border-radius: 4px;
    padding: 0 4px;
  }
  .ico {
    width: 16px;
    height: 16px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
  }
</style>
