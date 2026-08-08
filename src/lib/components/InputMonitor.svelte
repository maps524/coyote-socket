<script lang="ts">
  import { onMount, onDestroy, untrack } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { Activity, Radio, Zap, MapPin, RotateCw, MoveHorizontal, Minimize2 } from 'lucide-svelte';
  import { currentInputSource, updateButtplugFeatures } from '$lib/stores/inputSource';
  import { refreshConnectionStatus } from '$lib/stores/stateSync';
  import { gamepadStatus } from '$lib/stores/gamepadStatus';
  import { inputBus } from '$lib/stores/inputBus';
  import SynthWaveformChart from './SynthWaveformChart.svelte';
  import WaveformChart from './WaveformChart.svelte';

  interface ChannelOutput {
    raw_intensity: number;
    scaled_intensity: number;
    waveform: number[];
    frequency: number;
    range_min: number;
    range_max: number;
  }

  interface DeviceOutput {
    timestamp: number;
    channel_a: ChannelOutput;
    channel_b: ChannelOutput;
    is_connected: boolean;
  }

  // T-Code input state - dynamically populated from backend
  interface TCodeAxisValue {
    axis: string;
    value: number;
  }

  // Buttplug feature display state
  interface ButtplugFeatureDisplay {
    key: string;        // e.g., "Vibrate_0", "Linear_1"
    featureType: string; // e.g., "Vibrate", "Linear", "Rotate"
    index: number;       // Feature index (0, 1, 2...)
    value: number;       // 0.0-1.0
  }

  // Display state for T-Code axes - populated dynamically from received commands
  let tcodeAxes: TCodeAxisValue[] = [];

  // Display lists derived from $inputBus, partitioned by axis-name prefix
  // (sub G.3): bare names → T-Code, `GP_*` → gamepad, `bp:*` → buttplug.
  let networkAxes: TCodeAxisValue[] = $state([]);
  let gamepadAxes: TCodeAxisValue[] = $state([]);

  // Sticky key sets — the union of every key we've seen for each source while
  // the current protocol session has been alive. Used so that an explicit Stop
  // (which empties the live map) still renders bars at 0 instead of collapsing
  // the section to a placeholder. Reset when the protocol disconnects.
  let knownNetworkAxisKeys: string[] = $state([]);
  let knownButtplugFeatureKeys: string[] = $state([]);

  function isGamepadKey(k: string): boolean {
    return k.startsWith('GP_');
  }

  function isButtplugKey(k: string): boolean {
    return k.startsWith('bp:');
  }

  // Filter out the bp: control axes (LinearCmd_<i>, RotateDir_<i>) — those
  // are watermark / direction signals, not user-facing feature values, and
  // the legacy `get_buttplug_features` projection skipped them too.
  function isButtplugDisplayKey(stripped: string): boolean {
    return !stripped.startsWith('LinearCmd_') && !stripped.startsWith('RotateDir_');
  }

  // Buttplug features - populated dynamically from backend
  let buttplugFeatures: ButtplugFeatureDisplay[] = $state([]);

  let isInputConnected = $state(false);

  // Output state (Device)
  let deviceOutput: DeviceOutput | null = null;
  let isOutputConnected = $state(false);

  // Waveform chart settings
  let waveformBufferMs = $state(2000);
  let chartType: 'synth' | 'envelope' = $state('synth');

  let statusPollInterval: ReturnType<typeof setInterval> | null = null;

  interface Props {
    compact?: boolean;
  }

  let { compact = true }: Props = $props();

  // Subscribe to input source to detect changes
  let inputSource = $derived($currentInputSource);

  // Clear sticky key sets when the relevant protocol drops, so an old session's
  // keys don't carry over after a disconnect/reconnect to a different sender.
  $effect(() => {
    if (inputSource !== 'tcode') {
      knownNetworkAxisKeys = [];
    }
  });
  $effect(() => {
    if (inputSource !== 'buttplug' && inputSource !== 'lovense') {
      knownButtplugFeatureKeys = [];
    }
  });

  // Reactive: whenever the bus map changes, recompute the three display
  // lists. `inputBus` rAF-coalesces its writes (see inputBus.ts), so this
  // block runs at most once per painted frame even when the backend emits
  // hundreds of `bus-update` events per second — the recompute cost is
  // per-frame, not per-event. Sticky keys preserve last-known entries so a
  // Stop command's bus clear doesn't collapse the section.
  $effect(() => {
    const bus = $inputBus; // sole reactive dependency
    // Sticky-key accumulation reads AND writes known* keys; untrack so those
    // self-writes don't retrigger this effect (was legacy_recursive_reactive_block).
    untrack(() => {
    const networkLive: Record<string, number> = {};
    const gamepadLive: Record<string, number> = {};
    const buttplugLive: Record<string, number> = {};
    for (const [axis, sample] of Object.entries(bus)) {
      if (isGamepadKey(axis)) {
        gamepadLive[axis] = sample.value;
      } else if (isButtplugKey(axis)) {
        const stripped = axis.slice(3); // drop "bp:"
        if (isButtplugDisplayKey(stripped)) {
          buttplugLive[stripped] = sample.value;
        }
      } else {
        networkLive[axis] = sample.value;
        isInputConnected = true;
      }
    }

    for (const k of Object.keys(networkLive)) {
      if (!knownNetworkAxisKeys.includes(k)) {
        knownNetworkAxisKeys = [...knownNetworkAxisKeys, k].sort((a, b) => a.localeCompare(b));
      }
    }
    networkAxes = knownNetworkAxisKeys.map((axis) => ({ axis, value: networkLive[axis] ?? 0 }));
    gamepadAxes = Object.entries(gamepadLive)
      .map(([axis, value]) => ({ axis, value }))
      .sort((a, b) => a.axis.localeCompare(b.axis));

    for (const k of Object.keys(buttplugLive)) {
      if (!knownButtplugFeatureKeys.includes(k)) {
        knownButtplugFeatureKeys = [...knownButtplugFeatureKeys, k].sort((a, b) => a.localeCompare(b));
      }
    }
    buttplugFeatures = knownButtplugFeatureKeys.map((key) => {
      const parts = key.split('_');
      const featureType = parts[0] || key;
      const index = parseInt(parts[1] || '0', 10);
      return { key, featureType, index, value: buttplugLive[key] ?? 0 };
    });
    updateButtplugFeatures(
      buttplugFeatures.map((f) => ({
        featureType: f.featureType,
        featureIndex: f.index,
        value: f.value,
        label: `${f.featureType} ${f.index + 1}`
      }))
    );
    if (buttplugFeatures.some((f) => f.value > 0)) {
      isInputConnected = true;
    }
    });
  });

  onMount(async () => {
    // Poll less frequently for connection status, logs, and device output (1Hz)
    statusPollInterval = setInterval(pollStatus, 1000);

    // Initial poll
    pollStatus();
  });

  onDestroy(() => {
    if (statusPollInterval) clearInterval(statusPollInterval);
  });

  async function pollStatus() {
    try {
      // Refresh connection status
      const status = await refreshConnectionStatus();
      isInputConnected = status.websocket_running && status.detected_input_protocol !== 'none';

      // Get device output status
      const output = await invoke<DeviceOutput>('get_device_output');
      deviceOutput = output;
      isOutputConnected = output.is_connected;
    } catch (error) {
      console.error('Failed to poll status:', error);
    }
  }

  // Get progress bar percentage (value is 0-1)
  function getProgressPercent(value: number): number {
    return Math.min(100, Math.max(0, value * 100));
  }

  // Get icon component for Buttplug feature type
  function getFeatureIcon(featureType: string): any {
    switch (featureType) {
      case 'PositionWithDuration': return MapPin;
      case 'Rotate': return RotateCw;
      case 'Oscillate': return MoveHorizontal;
      case 'Vibrate': return Activity;
      case 'Constrict': return Minimize2;
      default: return Activity;
    }
  }
</script>

<div data-testid="input-monitor" class="bg-card border border-border rounded-lg overflow-hidden {compact ? 'text-xs' : ''}">
  <!-- Header -->
  <div class="flex items-center justify-between px-3 py-2 bg-muted/30 border-b border-border">
    <div class="flex items-center gap-2">
      <Activity class="h-4 w-4 text-primary" />
      <span class="font-medium">Input Monitor</span>
    </div>
    <div class="flex items-center gap-3">
      <!-- Input status -->
      <span class="flex items-center gap-1 {isInputConnected ? 'text-green-500' : 'text-muted-foreground'}">
        <Radio class="h-3 w-3 {isInputConnected ? 'animate-pulse' : ''}" />
        <span class="text-xs">In</span>
      </span>
      <!-- Output status -->
      <span class="flex items-center gap-1 {isOutputConnected ? 'text-green-500' : 'text-muted-foreground'}">
        <Zap class="h-3 w-3 {isOutputConnected ? 'animate-pulse' : ''}" />
        <span class="text-xs">Out</span>
      </span>
    </div>
  </div>

  <!-- Input & Output Side by Side -->
  <div class="grid grid-cols-2 divide-x divide-border">
    <!-- INPUT Section.
         Each input source renders independently — gamepad, network T-Code,
         and Buttplug/Lovense can all be live at the same time and are shown
         in their own sub-sections. A "waiting" placeholder fills in only
         when nothing is contributing. -->
    <div class="p-3 flex flex-col gap-2">
      <div class="text-[10px] text-muted-foreground font-medium">INPUT (Target)</div>

      {#if !$gamepadStatus.connected && inputSource === 'none'}
        <div class="flex-1 flex items-center justify-center text-muted-foreground text-[10px]">
          Waiting for input...
        </div>
      {/if}

      <!-- Gamepad sub-section (independent of network input). Renders whenever
           a controller is connected, since axes report center even when idle. -->
      {#if $gamepadStatus.connected && gamepadAxes.length > 0}
        <div class="space-y-1">
          <div class="text-[9px] uppercase tracking-wider text-muted-foreground/70">Gamepad</div>
          <div class="grid grid-cols-2 gap-1 font-mono text-[10px]">
            {#each gamepadAxes as axis (axis.axis)}
              <div class="relative h-4 bg-muted rounded-sm overflow-hidden">
                <div
                  class="absolute inset-y-0 left-0 bg-emerald-500/40"
                  style="width: {getProgressPercent(axis.value)}%"
></div>
                <div class="absolute inset-0 flex items-center justify-between px-1.5">
                  <span class="font-medium text-foreground">{axis.axis.replace('GP_', '')}</span>
                  <span class="text-foreground/80">{Math.round(axis.value * 100)}</span>
                </div>
              </div>
            {/each}
          </div>
        </div>
      {/if}

      <!-- Network T-Code sub-section. Renders last-known positions for as long
           as the protocol is detected as T-Code; the connection drop event
           clears `inputSource` back to 'none' which hides this. -->
      {#if inputSource === 'tcode' && networkAxes.length > 0}
        <div class="space-y-1">
          <div class="text-[9px] uppercase tracking-wider text-muted-foreground/70">T-Code</div>
          <div class="grid grid-cols-2 gap-1 font-mono text-[10px]">
            {#each networkAxes as axis (axis.axis)}
              <div class="relative h-4 bg-muted rounded-sm overflow-hidden">
                <div
                  class="absolute inset-y-0 left-0 bg-primary/50"
                  style="width: {getProgressPercent(axis.value)}%"
></div>
                <div class="absolute inset-0 flex items-center justify-between px-1.5">
                  <span class="font-medium text-foreground">{axis.axis}</span>
                  <span class="text-foreground/80">{Math.round(axis.value * 100)}</span>
                </div>
              </div>
            {/each}
          </div>
        </div>
      {/if}

      <!-- Buttplug / Lovense sub-section (shared feature map). Stays visible
           for the lifetime of the protocol detection — a Stop command (which
           empties the feature map) shouldn't make the section disappear, only
           a real disconnect should. -->
      {#if (inputSource === 'buttplug' || inputSource === 'lovense') && buttplugFeatures.length > 0}
        <div class="space-y-1">
          <div class="text-[9px] uppercase tracking-wider text-muted-foreground/70">
            {inputSource === 'lovense' ? 'Lovense' : 'Buttplug'}
          </div>
          <div class="grid grid-cols-2 gap-1 font-mono text-[10px]">
            {#each buttplugFeatures as feature (feature.key)}
              {@const SvelteComponent = getFeatureIcon(feature.featureType)}
              <div class="relative h-4 bg-muted rounded-sm overflow-hidden">
                <div
                  class="absolute inset-y-0 left-0 bg-primary/50"
                  style="width: {getProgressPercent(feature.value)}%"
></div>
                <div class="absolute inset-0 flex items-center justify-between px-1.5">
                  <span class="flex items-center gap-0.5 font-medium text-foreground">
                    <SvelteComponent class="h-2.5 w-2.5" />
                    <span class="text-[9px]">{feature.index + 1}</span>
                  </span>
                  <span class="text-foreground/80">{Math.round(feature.value * 100)}</span>
                </div>
              </div>
            {/each}
          </div>
        </div>
      {/if}
    </div>

    <!-- OUTPUT Section - Waveform Chart -->
    <div class="p-3">
      <div class="flex items-center justify-between mb-2">
        <span class="text-[10px] text-muted-foreground font-medium">OUTPUT (Device)</span>
        <div class="flex items-center gap-2">
          <select
            bind:value={chartType}
            class="text-[10px] bg-muted text-muted-foreground border-none rounded px-1 py-0.5 cursor-pointer"
            title="Chart display type"
          >
            <option value="synth">Synth</option>
            <option value="envelope">Envelope</option>
          </select>
          <input
            type="range"
            min="1000"
            max="10000"
            step="1000"
            bind:value={waveformBufferMs}
            class="buffer-slider w-16 h-2 cursor-pointer rounded-full"
            style="background: linear-gradient(to right, hsl(var(--primary)) 0%, hsl(var(--primary)) {((waveformBufferMs - 1000) / 9000) * 100}%, hsl(var(--muted)) {((waveformBufferMs - 1000) / 9000) * 100}%, hsl(var(--muted)) 100%)"
            title="Buffer duration: {waveformBufferMs / 1000}s"
          />
          <span class="text-[10px] text-muted-foreground w-4">{waveformBufferMs / 1000}s</span>
        </div>
      </div>
      {#if chartType === 'synth'}
        <SynthWaveformChart height={100} bufferDurationMs={waveformBufferMs} />
      {:else}
        <WaveformChart height={100} bufferDurationMs={waveformBufferMs} />
      {/if}
    </div>
  </div>
</div>

<style>
  /* Compact slider for buffer duration - similar to main Slider but smaller */
  .buffer-slider {
    -webkit-appearance: none;
    appearance: none;
  }

  .buffer-slider::-webkit-slider-thumb {
    -webkit-appearance: none;
    appearance: none;
    width: 14px;
    height: 14px;
    background: hsl(var(--primary));
    border: 2px solid hsl(var(--background));
    border-radius: 50%;
    cursor: pointer;
    box-shadow: 0 0 0 1px hsl(var(--primary) / 0.2), 0 0 8px hsl(var(--primary) / 0.4);
    transition: all 0.15s ease;
  }

  .buffer-slider::-webkit-slider-thumb:hover {
    box-shadow: 0 0 0 3px hsl(var(--primary) / 0.2), 0 0 12px hsl(var(--primary) / 0.6);
    transform: scale(1.1);
  }

  .buffer-slider::-moz-range-thumb {
    width: 14px;
    height: 14px;
    background: hsl(var(--primary));
    border: 2px solid hsl(var(--background));
    border-radius: 50%;
    cursor: pointer;
    box-shadow: 0 0 0 1px hsl(var(--primary) / 0.2), 0 0 8px hsl(var(--primary) / 0.4);
    transition: all 0.15s ease;
  }

  .buffer-slider::-moz-range-thumb:hover {
    box-shadow: 0 0 0 3px hsl(var(--primary) / 0.2), 0 0 12px hsl(var(--primary) / 0.6);
    transform: scale(1.1);
  }
</style>
