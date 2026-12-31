<script lang="ts">
  import { createEventDispatcher, onDestroy, untrack } from 'svelte';
  import type { ParameterSource, CurveType, Transform } from '$lib/types/modulation.js';
  import { Info, Link, Gamepad2 } from 'lucide-svelte';
  import Tooltip from './Tooltip.svelte';
  import Slider from './Slider.svelte';
  import Popover from './Popover.svelte';
  import TransformsEditor from './TransformsEditor.svelte';
  import { knownAxes } from '$lib/stores/inputBus.js';

  
  interface Props {
    // Props
    channel: 'A' | 'B';
    parameterName?: string;
    source: ParameterSource;
    indicatorValue?: number; // 0-1 normalized input position
    ghostValue?: number | null; // 0-1 undelayed input (only when the link has a delay)
    min?: number;
    max?: number;
    step?: number;
    compact?: boolean;
    showLabels?: boolean;
    showWrapper?: boolean;
    tooltip?: string; // Optional tooltip text
    isIntensity?: boolean; // Special handling for intensity display
    wheelStep?: ((currentValue: number, direction: 'up' | 'down') => number) | undefined;
  }

  let {
    channel,
    parameterName = 'Parameter',
    source,
    indicatorValue = 0,
    ghostValue = null,
    min = 0,
    max = 200,
    step = 2,
    compact = false,
    showLabels = true,
    showWrapper = true,
    tooltip = '',
    isIntensity = false,
    wheelStep = undefined
  }: Props = $props();

  const dispatch = createEventDispatcher<{
    sourceChange: ParameterSource;
    rangeChange: { min: number; max: number };
  }>();

  // Axis button grid layout. T-Code rows + gamepad row.
  const axisRows = [
    ['L0', 'L1', 'L2'],
    ['R0', 'R1', 'R2']
  ];
  const gamepadAxisRows = [
    ['GP_LX', 'GP_LY', 'GP_LT'],
    ['GP_RX', 'GP_RY', 'GP_RT']
  ];

  // By design: the picker shows only axis groups that are
  // actually active. We drive group visibility off the live `inputBus`
  // (`knownAxes` = union of every axis the bus has seen this session) —
  // no input-mode toggle, no separation. T-Code → bare names, gamepad →
  // `GP_*`, Buttplug → `bp:*`. The `bp:` control axes (`LinearCmd_<i>` /
  // `RotateDir_<i>`) are watermark/direction signals, not user-pickable
  // sources, so they're filtered out (same rule as InputMonitor).
  function isBpDisplayAxis(axis: string): boolean {
    if (!axis.startsWith('bp:')) return false;
    const stripped = axis.slice(3);
    return !stripped.startsWith('LinearCmd_') && !stripped.startsWith('RotateDir_');
  }



  // Curve options for dropdown
  const curveOptions: { value: CurveType; label: string }[] = [
    { value: 'linear', label: 'Linear' },
    { value: 'exponential', label: 'Exponential' },
    { value: 'logarithmic', label: 'Logarithmic' },
    { value: 's-curve', label: 'S-Curve' },
    { value: 'inverse', label: 'Inverse' }
  ];

  // Local values for range handles
  // Always read from source to preserve both staticValue AND rangeMin/Max when switching modes
  let minValue = $state(source.rangeMin ?? min);
  let maxValue = $state(source.rangeMax ?? max);
  let staticValue = $state(source.staticValue ?? 100);

  // Source selection
  let selectedSource = $state(source.type === 'static' ? 'static' : (source.sourceAxis ?? 'L0'));
  let selectedCurve: CurveType = $state(source.curve ?? 'linear');
  let curveStrength: number = $state(source.curveStrength ?? 2.0);
  let midpointEnabled: boolean = $state(source.midpoint ?? false);


  // Popover state
  let popoverOpen = $state(false);





  // Format value for display
  function formatValue(value: number): string {
    if (parameterName.toLowerCase().includes('frequency') && !parameterName.toLowerCase().includes('balance')) {
      const period = Math.round(1000 / value);
      const actualFreq = 1000 / period;
      return `${actualFreq.toFixed(1)} Hz`;
    } else if (isIntensity) {
      return `${Math.round(value / 2)}%`;
    } else {
      return `${Math.round(value)}`;
    }
  }

  // Format intensity range display: "{distance} | {max}"
  function formatIntensityRange(minVal: number, maxVal: number): string {
    const distance = (maxVal - minVal) / 2;
    const maximum = maxVal / 2;
    return `${Math.round(distance)}% | ${Math.round(maximum)}%`;
  }

  // Handle axis button click (radio button behavior - click again to deselect)
  function handleAxisClick(axis: string) {
    if (selectedSource === axis) {
      // Clicking the already-selected axis deselects it (return to static)
      // Include both staticValue AND range values to preserve both when switching
      dispatch('sourceChange', {
        type: 'static',
        staticValue: staticValue,
        rangeMin: minValue,
        rangeMax: maxValue,
        curve: selectedCurve,
        midpoint: midpointEnabled,
        // Preserve attached transforms across an axis-deselect; they're a
        // property of the parameter link, not the axis pick.
        transforms: source.transforms
      });
    } else {
      // Select this axis
      // Include staticValue to preserve it when switching back to static later
      dispatch('sourceChange', {
        type: 'linked',
        sourceAxis: axis,
        staticValue: staticValue,  // Preserve static value for when user switches back
        rangeMin: minValue,
        rangeMax: maxValue,
        curve: selectedCurve,
        curveStrength: curveStrength,
        midpoint: midpointEnabled,
        // Same reasoning — switching axis keeps the attached transforms.
        transforms: source.transforms
      });
    }
  }

  // Handle transforms list changes (sub G.2 — TransformsEditor). Merges
  // the new vector into the source and round-trips through the same
  // sourceChange path, preserving everything else (axis pick, range,
  // curve, etc.) so the debounced apply_channel_config sync stays
  // correct.
  function handleTransformsChange(event: CustomEvent<Transform[]>) {
    dispatch('sourceChange', {
      ...source,
      staticValue: staticValue,
      rangeMin: minValue,
      rangeMax: maxValue,
      curve: selectedCurve,
      curveStrength: curveStrength,
      midpoint: midpointEnabled,
      transforms: event.detail
    });
  }

  // Handle curve selection change
  function handleCurveChange(event: Event) {
    const target = event.target as HTMLSelectElement;
    selectedCurve = target.value as CurveType;

    // Always include all values to preserve state
    dispatch('sourceChange', {
      ...source,
      staticValue: staticValue,
      rangeMin: minValue,
      rangeMax: maxValue,
      curve: selectedCurve,
      curveStrength: curveStrength,
      midpoint: midpointEnabled
    });
  }

  // Handle curve strength change
  function handleStrengthChange(event: CustomEvent<number>) {
    curveStrength = event.detail;

    dispatch('sourceChange', {
      ...source,
      staticValue: staticValue,
      rangeMin: minValue,
      rangeMax: maxValue,
      curve: selectedCurve,
      curveStrength: curveStrength,
      midpoint: midpointEnabled
    });
  }

  // Handle midpoint toggle change
  function handleMidpointChange(event: Event) {
    const target = event.target as HTMLInputElement;
    midpointEnabled = target.checked;

    dispatch('sourceChange', {
      ...source,
      staticValue: staticValue,
      rangeMin: minValue,
      rangeMax: maxValue,
      curve: selectedCurve,
      curveStrength: curveStrength,
      midpoint: midpointEnabled
    });
  }

  // Input delay (chase). Off-state is `delayMs: undefined` so toggling on with
  // a zero-value slider stays distinguishable from "disabled" after a
  // round-trip (settings persist delayEnabled separately from delayMs).
  // The toggle derives from the round-tripped source, not local state.
  let delayEnabled = $derived(source.delayMs !== undefined);
  let delayMs: number = $state(source.delayMs ?? 0);

  function dispatchDelay(next: number | undefined) {
    dispatch('sourceChange', {
      ...source,
      staticValue: staticValue,
      rangeMin: minValue,
      rangeMax: maxValue,
      curve: selectedCurve,
      curveStrength: curveStrength,
      midpoint: midpointEnabled,
      delayMs: next
    });
  }

  function handleDelayToggle(event: Event) {
    const target = event.target as HTMLInputElement;
    dispatchDelay(target.checked ? delayMs : undefined);
  }

  // Snap to 25ms steps to match device slot timing.
  function handleDelayChange(event: CustomEvent<number>) {
    delayMs = Math.max(0, Math.min(1000, Math.round(event.detail / 25) * 25));
    dispatchDelay(delayMs);
  }

  // Handle static value change
  function handleStaticInput(event: Event) {
    const target = event.target as HTMLInputElement;
    const newValue = Number(target.value);
    staticValue = newValue;

    // Always include range values to preserve them
    dispatch('sourceChange', {
      ...source,
      staticValue: newValue,
      rangeMin: minValue,
      rangeMax: maxValue,
      midpoint: midpointEnabled
    });
  }

  // Handle min range change
  function handleMinInput(event: Event) {
    const target = event.target as HTMLInputElement;
    const newValue = Number(target.value);

    if (newValue < maxValue) {
      minValue = newValue;
    } else {
      minValue = maxValue - step;
    }

    dispatch('rangeChange', { min: minValue, max: maxValue });

    // Always include staticValue to preserve it
    dispatch('sourceChange', {
      ...source,
      staticValue: staticValue,
      rangeMin: minValue,
      rangeMax: maxValue,
      midpoint: midpointEnabled
    });
  }

  // Handle max range change
  function handleMaxInput(event: Event) {
    const target = event.target as HTMLInputElement;
    const newValue = Number(target.value);

    if (newValue > minValue) {
      maxValue = newValue;
    } else {
      maxValue = minValue + step;
    }

    dispatch('rangeChange', { min: minValue, max: maxValue });

    // Always include staticValue to preserve it
    dispatch('sourceChange', {
      ...source,
      staticValue: staticValue,
      rangeMin: minValue,
      rangeMax: maxValue,
      midpoint: midpointEnabled
    });
  }

  // Mouse wheel handling for static slider
  function handleStaticWheel(event: WheelEvent) {
    if (source.type !== 'static') return;
    event.preventDefault();

    const direction = event.deltaY < 0 ? 'up' : 'down';
    let newValue: number;

    if (wheelStep) {
      newValue = wheelStep(staticValue, direction);
    } else {
      const delta = direction === 'up' ? step : -step;
      newValue = staticValue + delta;
    }

    newValue = Math.max(min, Math.min(max, newValue));

    if (newValue !== staticValue) {
      staticValue = newValue;
      // Include range values to preserve them
      dispatch('sourceChange', {
        ...source,
        staticValue: newValue,
        rangeMin: minValue,
        rangeMax: maxValue,
        midpoint: midpointEnabled
      });
    }
  }

  // Mouse wheel handling for range adjustment
  function handleRangeWheel(event: WheelEvent) {
    event.preventDefault();
    const delta = event.deltaY < 0 ? step : -step;

    if (event.ctrlKey) {
      const newMin = Math.max(min, Math.min(maxValue - step, minValue + delta));
      minValue = newMin;
      dispatch('rangeChange', { min: minValue, max: maxValue });
      // Include staticValue to preserve it
      dispatch('sourceChange', { ...source, staticValue: staticValue, rangeMin: minValue, rangeMax: maxValue, midpoint: midpointEnabled });
    } else if (event.shiftKey) {
      const newMax = Math.max(minValue + step, Math.min(max, maxValue + delta));
      maxValue = newMax;
      dispatch('rangeChange', { min: minValue, max: maxValue });
      // Include staticValue to preserve it
      dispatch('sourceChange', { ...source, staticValue: staticValue, rangeMin: minValue, rangeMax: maxValue, midpoint: midpointEnabled });
    } else {
      const rangeSize = maxValue - minValue;
      const newMin = Math.max(min, Math.min(max - rangeSize, minValue + delta));
      const newMax = newMin + rangeSize;
      minValue = newMin;
      maxValue = newMax;
      dispatch('rangeChange', { min: minValue, max: maxValue });
      // Include staticValue to preserve it
      dispatch('sourceChange', { ...source, staticValue: staticValue, rangeMin: minValue, rangeMax: maxValue, midpoint: midpointEnabled });
    }
  }

  // Range area drag implementation
  let rangeTrackEl: HTMLDivElement = $state()!;
  let draggingMode: 'min' | 'max' | 'range' | null = $state(null);
  let dragStartX = 0;
  let dragStartMin = 0;
  let dragStartMax = 0;

  function handleRangeAreaMouseDown(event: MouseEvent) {
    const target = event.target as HTMLElement;
    if (target.classList.contains('range-thumb')) return;

    const rect = rangeTrackEl.getBoundingClientRect();
    const clickPercent = (event.clientX - rect.left) / rect.width;
    const clickValue = clickPercent * max;

    if (clickValue >= minValue && clickValue <= maxValue) {
      event.preventDefault();
      draggingMode = 'range';
      dragStartX = event.clientX;
      dragStartMin = minValue;
      dragStartMax = maxValue;
      document.addEventListener('mousemove', handleRangeMouseMove);
      document.addEventListener('mouseup', handleRangeMouseUp);
    }
  }

  function handleRangeMouseMove(event: MouseEvent) {
    if (!draggingMode || !rangeTrackEl) return;

    const rect = rangeTrackEl.getBoundingClientRect();
    const deltaX = event.clientX - dragStartX;
    const deltaValue = Math.round((deltaX / rect.width) * max / step) * step;

    if (draggingMode === 'range') {
      const rangeSize = dragStartMax - dragStartMin;
      let newMin = dragStartMin + deltaValue;
      let newMax = dragStartMax + deltaValue;

      if (newMin < min) {
        newMin = min;
        newMax = min + rangeSize;
      }
      if (newMax > max) {
        newMax = max;
        newMin = max - rangeSize;
      }

      minValue = newMin;
      maxValue = newMax;
      dispatch('rangeChange', { min: minValue, max: maxValue });
      // Include staticValue to preserve it
      dispatch('sourceChange', { ...source, staticValue: staticValue, rangeMin: minValue, rangeMax: maxValue, midpoint: midpointEnabled });
    }
  }

  function handleRangeMouseUp() {
    draggingMode = null;
    document.removeEventListener('mousemove', handleRangeMouseMove);
    document.removeEventListener('mouseup', handleRangeMouseUp);
  }

  onDestroy(() => {
    document.removeEventListener('mousemove', handleRangeMouseMove);
    document.removeEventListener('mouseup', handleRangeMouseUp);
  });
  // Sub G.3 unified the editor — Linked iff source_type is 'linked'.
  // The previous Buttplug-mode branch (hasButtplugLinks) is gone with
  // the legacy ButtplugLinkPanel.
  let isLinked = $derived(source.type === 'linked');
  // Update local values when source prop changes
  // Always sync all values from source to preserve them when switching modes
  $effect(() => {
    minValue = source.rangeMin ?? min;
    maxValue = source.rangeMax ?? max;
    staticValue = source.staticValue ?? untrack(() => staticValue); // Keep current if not in source (untrack: avoid self-dependency recursion)
    selectedCurve = source.curve ?? 'linear';
    curveStrength = source.curveStrength ?? 2.0;
    midpointEnabled = source.midpoint ?? false;
    delayMs = source.delayMs ?? untrack(() => delayMs); // keep last slider value while disabled

    if (source.type === 'linked') {
      selectedSource = source.sourceAxis ?? 'L0';
    } else {
      selectedSource = 'static';
    }
  });
  // A saved preset can reference an axis that isn't live yet (e.g. a
  // `bp:Vibrate_0` link loaded before the Buttplug client connects). Keep
  // the currently-selected axis visible regardless so the chip still
  // renders and can be deselected.
  let selectedBp = $derived(isLinked && selectedSource.startsWith('bp:') ? selectedSource : null);
  let selectedIsTcode = $derived(isLinked && !selectedSource.startsWith('GP_') && !selectedSource.startsWith('bp:'));
  let selectedIsGamepad = $derived(isLinked && selectedSource.startsWith('GP_'));
  let hasTcodeAxes = $derived(selectedIsTcode
    || $knownAxes.some((a) => !a.startsWith('GP_') && !a.startsWith('bp:')));
  let hasGamepadAxes = $derived(selectedIsGamepad || $knownAxes.some((a) => a.startsWith('GP_')));
  let buttplugAxes = $derived(Array.from(
    new Set([
      ...$knownAxes.filter(isBpDisplayAxis),
      ...(selectedBp ? [selectedBp] : [])
    ])
  ).sort((a, b) => a.localeCompare(b)));
  // Does the selected curve support strength adjustment?
  let curveSupportsStrength = $derived(selectedCurve === 'exponential' || selectedCurve === 'logarithmic');
  // Calculate percentage positions for range handles
  let minPercent = $derived((minValue / max) * 100);
  let maxPercent = $derived((maxValue / max) * 100);
  // Calculate indicator position within the min-max range
  let indicatorPercent = $derived(minPercent + (indicatorValue * (maxPercent - minPercent)));
  let ghostPercent = $derived(ghostValue === null ? null : minPercent + ghostValue * (maxPercent - minPercent));
</script>

<div class="{showWrapper ? (compact ? 'space-y-1' : 'bg-card border rounded-lg p-4') : 'space-y-1'}">
  {#if showLabels}
  <!-- Label row with source indicator and value -->
  <div class="flex items-center justify-between text-xs">
    <div class="flex items-center gap-1.5">
      <!-- Parameter label (white) -->
      <span class="font-medium text-foreground">{parameterName}</span>

      <!-- Info tooltip -->
      {#if tooltip}
        <Tooltip content={tooltip}>
          <Info class="h-3 w-3 text-muted-foreground cursor-help" />
        </Tooltip>
      {/if}

      <!-- Source popover. Sub G.3 unified the editor — one path for
           T-Code, gamepad, and Buttplug links. Buttplug-side feature
           pickers now live in the transforms list (Vibrate, Oscillate,
           Rotate, Constrict variants); the parameter's `source_axis`
           is picked from the same axis-button grid that T-Code uses,
           and `bp:*` axes show up there as the user-typed name in the
           transforms editor (sub G.3.2 will replace the typed-name
           inputs with a discovery dropdown driven by the bus store). -->
      <Popover bind:open={popoverOpen} compact={true} contentClass="w-[160px]! min-w-0">
        {#snippet trigger()}
                    <button
            
            type="button"
            class="inline-flex items-center justify-center gap-0.5 px-1.5 h-5 rounded text-xs font-mono
                   bg-muted/50 hover:bg-muted border border-border/50 transition-colors min-w-[28px]
                   {isLinked ? (channel === 'A' ? 'text-primary' : 'text-secondary') : 'text-muted-foreground'}"
          >
            {#if isLinked}
              {#if selectedSource.startsWith('GP_')}
                <Gamepad2 class="h-3 w-3" />
                <span class="leading-none">{selectedSource.replace('GP_', '')}</span>
              {:else if selectedSource.startsWith('bp:')}
                <span class="leading-none">{selectedSource.slice(3)}</span>
              {:else}
                <span class="leading-none">{selectedSource}</span>
              {/if}
            {:else}
              <Link class="h-3.5 w-3.5 opacity-80" />
            {/if}
          </button>
                  {/snippet}

        <div class="space-y-1 mb-2">
          <!-- Axis groups render only when their source is active (per the
               unified-bus model: no input-mode toggle, the bus presence
               drives visibility). T-Code shows the full canonical grid
               when any bare axis is live; gamepad + Buttplug likewise. -->
          {#if hasTcodeAxes}
            {#each axisRows as row, ri (ri)}
              <div class="flex gap-1">
                {#each row as axis (axis)}
                  <button
                    type="button"
                    class="flex-1 px-2 py-1 text-xs font-mono rounded transition-colors
                           {selectedSource === axis
                             ? (channel === 'A' ? 'bg-primary text-primary-foreground' : 'bg-secondary text-secondary-foreground')
                             : 'bg-muted/50 hover:bg-muted text-foreground'}"
                    onclick={() => handleAxisClick(axis)}
                  >
                    {axis}
                  </button>
                {/each}
              </div>
            {/each}
          {/if}

          <!-- Gamepad axis rows -->
          {#if hasGamepadAxes}
            <div class="pt-1 border-t border-border/50 text-[10px] text-muted-foreground">Gamepad</div>
            {#each gamepadAxisRows as row, ri (ri)}
              <div class="flex gap-1">
                {#each row as axis (axis)}
                  <button
                    type="button"
                    class="flex-1 px-2 py-1 text-[10px] font-mono rounded transition-colors
                           {selectedSource === axis
                             ? (channel === 'A' ? 'bg-primary text-primary-foreground' : 'bg-secondary text-secondary-foreground')
                             : 'bg-muted/50 hover:bg-muted text-foreground'}"
                    onclick={() => handleAxisClick(axis)}
                  >
                    {axis.replace('GP_', '')}
                  </button>
                {/each}
              </div>
            {/each}
          {/if}

          <!-- Buttplug feature axes (`bp:*`). Dynamic — one button per live
               feature, two per row. The full `bp:`-prefixed name is the
               source axis (what the resolver gate matches); the button
               label drops the prefix for readability. -->
          {#if buttplugAxes.length > 0}
            <div class="pt-1 border-t border-border/50 text-[10px] text-muted-foreground">Buttplug</div>
            <div class="grid grid-cols-2 gap-1">
              {#each buttplugAxes as axis (axis)}
                <button
                  type="button"
                  class="px-2 py-1 text-[10px] font-mono rounded transition-colors truncate
                         {selectedSource === axis
                           ? (channel === 'A' ? 'bg-primary text-primary-foreground' : 'bg-secondary text-secondary-foreground')
                           : 'bg-muted/50 hover:bg-muted text-foreground'}"
                  title={axis}
                  onclick={() => handleAxisClick(axis)}
                >
                  {axis.slice(3)}
                </button>
              {/each}
            </div>
          {/if}

          {#if !hasTcodeAxes && !hasGamepadAxes && buttplugAxes.length === 0}
            <div class="py-2 text-[10px] text-muted-foreground text-center">
              No input connected — link options appear when a source is active.
            </div>
          {/if}
        </div>

        <!-- Curve selector dropdown -->
        <select
          class="w-full px-2 py-1 pr-6 text-xs rounded border border-border bg-background text-foreground cursor-pointer appearance-none bg-no-repeat bg-right"
          style="background-image: url('data:image/svg+xml;charset=UTF-8,%3Csvg xmlns=%22http://www.w3.org/2000/svg%22 width=%2212%22 height=%2212%22 viewBox=%220 0 24 24%22 fill=%22none%22 stroke=%22%23888%22 stroke-width=%222%22%3E%3Cpath d=%22m6 9 6 6 6-6%22/%3E%3C/svg%3E'); background-position: right 6px center;"
          value={selectedCurve}
          onchange={handleCurveChange}
        >
          {#each curveOptions as option (option.value)}
            <option value={option.value}>{option.label}</option>
          {/each}
        </select>

        <!-- Curve strength slider (only for exponential/logarithmic) -->
        {#if curveSupportsStrength}
        <div class="mt-2 space-y-1">
          <div class="flex justify-between items-center text-[10px] text-muted-foreground">
            <span>Strength</span>
            <span class="font-mono">{curveStrength.toFixed(1)}</span>
          </div>
          <Slider
            value={curveStrength}
            min={0.5}
            max={3.0}
            step={0.1}
            variant={channel === 'A' ? 'primary' : 'secondary'}
            on:change={handleStrengthChange}
            class="h-3"
          />
        </div>
        {/if}

        <!-- Midpoint toggle -->
        <label class="mt-2 flex items-center justify-between cursor-pointer">
          <span class="text-[10px] text-muted-foreground">Midpoint</span>
          <input
            type="checkbox"
            checked={midpointEnabled}
            onchange={handleMidpointChange}
            class="w-4 h-4 rounded border-border bg-background text-primary focus:ring-primary focus:ring-offset-0 cursor-pointer"
          />
        </label>

        <!-- Input Delay toggle: linked value chases its input by N ms -->
        <label class="mt-2 flex items-center justify-between cursor-pointer">
          <span class="text-[10px] text-muted-foreground">Input Delay</span>
          <input
            type="checkbox"
            checked={delayEnabled}
            onchange={handleDelayToggle}
            class="w-4 h-4 rounded border-border bg-background text-primary focus:ring-primary focus:ring-offset-0 cursor-pointer"
          />
        </label>

        {#if delayEnabled}
        <div class="mt-1 space-y-1">
          <div class="flex justify-between items-center text-[10px] text-muted-foreground">
            <span>Lag</span>
            <span class="font-mono">{delayMs} ms</span>
          </div>
          <Slider
            value={delayMs}
            min={0}
            max={1000}
            step={25}
            variant={channel === 'A' ? 'primary' : 'secondary'}
            on:change={handleDelayChange}
            class="h-3"
          />
        </div>
        {/if}

        <!-- Transforms list. Transforms now apply to every link type
             (intensity runs through the engine-tail resolver; frequency /
             balance run through the resolver directly), so there's no
             inert-state hint to surface. -->
        <TransformsEditor
          {channel}
          transforms={source.transforms ?? []}
          on:change={handleTransformsChange}
        />
      </Popover>
    </div>

    <!-- Value display -->
    <div class="font-mono {channel === 'A' ? 'text-primary' : 'text-secondary'}">
      {#if isLinked}
        {#if isIntensity}
          {formatIntensityRange(minValue, maxValue)}
        {:else}
          {formatValue(minValue)} | {formatValue(maxValue)}
        {/if}
      {:else}
        {formatValue(staticValue)}
      {/if}
    </div>
  </div>
  {/if}

  {#if isLinked}
  <!-- Linked Mode: Range Slider with Position Indicator -->
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div
    bind:this={rangeTrackEl}
    class="range-slider-container relative w-full h-6"
    style="--min-percent: {minPercent}%; --max-percent: {maxPercent}%; --slider-color: hsl(var(--{channel === 'A' ? 'primary' : 'secondary'})); --slider-shadow-1: hsl(var(--{channel === 'A' ? 'primary' : 'secondary'}) / 0.2); --slider-shadow-2: hsl(var(--{channel === 'A' ? 'primary' : 'secondary'}) / 0.6); --slider-shadow-3: hsl(var(--{channel === 'A' ? 'primary' : 'secondary'}) / 0.8)"
    onwheel={handleRangeWheel}
    onmousedown={handleRangeAreaMouseDown}
  >
    <!-- Track background -->
    <div class="absolute top-1/2 -translate-y-1/2 left-0 right-0 h-3 bg-muted rounded-full pointer-events-none"></div>

    <!-- Active range highlight (grabbable for dragging) -->
    <div
      class="absolute top-1/2 -translate-y-1/2 h-3 rounded-full {channel === 'A' ? 'bg-primary' : 'bg-secondary'} cursor-grab"
      class:cursor-grabbing={draggingMode === 'range'}
      style="left: calc(12px + {minPercent} * (100% - 24px) / 100); width: calc({maxPercent - minPercent} * (100% - 24px) / 100); box-shadow: 0 0 10px var(--slider-shadow-2)"
    ></div>

    <!-- Current input position indicator.
         Inset by half-thumb-width on each side so 0% / 100% align with
         where the thumb visually sits at min / max (browsers position the
         thumb's center at min+half-thumb on the left, max-half-thumb on
         the right, not at the absolute edges of the input). -->
    {#if isLinked && ghostPercent !== null}
    <!-- Ghost: the input before its delay, so you can see what is coming. -->
    <div
      class="ghost-indicator absolute top-1/2 pointer-events-none z-20"
      style="left: calc(12px + {ghostPercent} * (100% - 24px) / 100);"
      title="Input now, before the delay"
    >
      <div class="absolute -translate-x-1/2 -translate-y-1/2 w-0.5 h-4 rounded-full bg-white/35"></div>
    </div>
    {/if}
    {#if isLinked}
    <div
      class="position-indicator absolute top-1/2 pointer-events-none z-20"
      style="left: calc(12px + {indicatorPercent} * (100% - 24px) / 100);"
    >
      <!-- Outer glow (largest, most diffuse) -->
      <div
        class="absolute -translate-x-1/2 -translate-y-1/2 w-4 h-6 rounded-full blur-md opacity-40"
        style="background: var(--slider-color)"
      ></div>
      <!-- Middle glow -->
      <div
        class="absolute -translate-x-1/2 -translate-y-1/2 w-2 h-5 rounded-full blur-xs opacity-60"
        style="background: var(--slider-color)"
      ></div>
      <!-- Core line (bright center) -->
      <div
        class="absolute -translate-x-1/2 -translate-y-1/2 w-1 h-4 rounded-full"
        style="background: var(--slider-color); box-shadow: 0 0 8px var(--slider-shadow-2), 0 0 4px var(--slider-color)"
      ></div>
      <!-- White highlight for visibility -->
      <div class="absolute -translate-x-1/2 -translate-y-1/2 w-0.5 h-3 bg-white/70 rounded-full"></div>
    </div>
    {/if}

    <!-- Min range input -->
    <input
      type="range"
      {min}
      {max}
      {step}
      value={minValue}
      oninput={handleMinInput}
      class="range-input range-input-min range-thumb absolute top-1/2 -translate-y-1/2 w-full h-3 appearance-none bg-transparent cursor-pointer"
    />

    <!-- Max range input -->
    <input
      type="range"
      {min}
      {max}
      {step}
      value={maxValue}
      oninput={handleMaxInput}
      class="range-input range-input-max range-thumb absolute top-1/2 -translate-y-1/2 w-full h-3 appearance-none bg-transparent cursor-pointer"
    />
  </div>
  {:else}
  <!-- Static Mode: Single Value Slider -->
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div
    class="relative w-full h-6"
    onwheel={handleStaticWheel}
  >
    <!-- Track background -->
    <div class="absolute top-1/2 -translate-y-1/2 left-0 right-0 h-3 bg-muted rounded-full"></div>

    <!-- Value highlight: anchored to absolute left, fills full track width. -->
    <div
      class="absolute top-1/2 -translate-y-1/2 h-3 rounded-full {channel === 'A' ? 'bg-primary' : 'bg-secondary'}"
      style="left: 0; width: {(staticValue / max) * 100}%;"
    ></div>

    <!-- Static value input -->
    <input
      type="range"
      {min}
      {max}
      {step}
      value={staticValue}
      oninput={handleStaticInput}
      class="static-input absolute top-1/2 -translate-y-1/2 w-full h-3 appearance-none bg-transparent cursor-pointer"
      style="--slider-color: hsl(var(--{channel === 'A' ? 'primary' : 'secondary'})); --slider-shadow-1: hsl(var(--{channel === 'A' ? 'primary' : 'secondary'}) / 0.2); --slider-shadow-2: hsl(var(--{channel === 'A' ? 'primary' : 'secondary'}) / 0.6); --slider-shadow-3: hsl(var(--{channel === 'A' ? 'primary' : 'secondary'}) / 0.8)"
    />
  </div>
  {/if}
</div>

<style>
  .range-slider-container {
    touch-action: none;
  }

  .range-input,
  .static-input {
    pointer-events: none;
    margin: 0;
    padding: 0;
  }

  .range-input::-webkit-slider-thumb,
  .static-input::-webkit-slider-thumb {
    pointer-events: auto;
    appearance: none;
    width: 24px;
    height: 24px;
    background: var(--slider-color, hsl(var(--primary)));
    border: 3px solid hsl(var(--background));
    border-radius: 50%;
    cursor: pointer;
    box-shadow: 0 0 0 1px var(--slider-shadow-1, hsl(var(--primary) / 0.2)), 0 0 15px var(--slider-shadow-2, hsl(var(--primary) / 0.6));
    transition: box-shadow 0.2s ease, transform 0.2s ease;
    position: relative;
    z-index: 1;
  }

  .range-input::-webkit-slider-thumb:hover,
  .static-input::-webkit-slider-thumb:hover {
    box-shadow: 0 0 0 6px var(--slider-shadow-1, hsl(var(--primary) / 0.2)), 0 0 25px var(--slider-shadow-3, hsl(var(--primary) / 0.8));
    transform: scale(1.1);
  }

  .range-input::-webkit-slider-thumb:active,
  .static-input::-webkit-slider-thumb:active {
    transform: scale(0.95);
  }

  .range-input::-moz-range-thumb,
  .static-input::-moz-range-thumb {
    pointer-events: auto;
    width: 24px;
    height: 24px;
    background: var(--slider-color, hsl(var(--primary)));
    border: 3px solid hsl(var(--background));
    border-radius: 50%;
    cursor: pointer;
    box-shadow: 0 0 0 1px var(--slider-shadow-1, hsl(var(--primary) / 0.2)), 0 0 15px var(--slider-shadow-2, hsl(var(--primary) / 0.6));
    transition: box-shadow 0.2s ease, transform 0.2s ease;
    position: relative;
    z-index: 1;
  }

  .range-input::-moz-range-thumb:hover,
  .static-input::-moz-range-thumb:hover {
    box-shadow: 0 0 0 6px var(--slider-shadow-1, hsl(var(--primary) / 0.2)), 0 0 25px var(--slider-shadow-3, hsl(var(--primary) / 0.8));
    transform: scale(1.1);
  }

  .range-input::-moz-range-thumb:active,
  .static-input::-moz-range-thumb:active {
    transform: scale(0.95);
  }

  .range-input::-webkit-slider-runnable-track,
  .static-input::-webkit-slider-runnable-track {
    background: transparent;
  }

  .range-input::-moz-range-track,
  .static-input::-moz-range-track {
    background: transparent;
  }

  .range-input:focus,
  .static-input:focus {
    outline: none;
  }

  .range-input:focus-visible::-webkit-slider-thumb,
  .static-input:focus-visible::-webkit-slider-thumb {
    box-shadow: 0 0 0 3px hsl(var(--background)), 0 0 0 5px hsl(var(--ring));
  }

  .range-input:focus-visible::-moz-range-thumb,
  .static-input:focus-visible::-moz-range-thumb {
    box-shadow: 0 0 0 3px hsl(var(--background)), 0 0 0 5px hsl(var(--ring));
  }

  /* Ensure max thumb is above min when they overlap */
  .range-input-max::-webkit-slider-thumb {
    z-index: 2;
  }

  .range-input-max::-moz-range-thumb {
    z-index: 2;
  }
</style>
