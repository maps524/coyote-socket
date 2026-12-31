<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { Plus, X, RefreshCw } from 'lucide-svelte';
  import Button from '$lib/components/ui/Button.svelte';
  import {
    scriptSettings,
    scriptStatus,
    saveScriptSettings,
    SCRIPT_AXES,
    PATTERN_KINDS,
    DEFAULT_AXIS_SETTINGS,
    profileAction,
    type ProfileOp,
    type PatternKind,
    type ScriptSettings,
    type FolderReport,
    type ScriptAxisSettings
  } from '$lib/stores/scriptPlayer';

  const DEFAULT_AXIS_MAP = [
    { suffix: '', axis: 'L0' },
    { suffix: 'stroke', axis: 'L0' },
    { suffix: 'surge', axis: 'L1' },
    { suffix: 'sway', axis: 'L2' },
    { suffix: 'twist', axis: 'R0' },
    { suffix: 'roll', axis: 'R1' },
    { suffix: 'pitch', axis: 'R2' }
  ];

  let settings = $derived($scriptSettings);
  let status = $derived($scriptStatus);

  let newFolder = $state('');
  let folderReports = $state<FolderReport[]>([]);
  let testResult = $state<{ ok: boolean; text: string } | null>(null);
  let testing = $state(false);
  let saveError = $state<string | null>(null);

  /** Preset chips for the Now playing dropdowns, edited as a list. */
  function presetText(list: number[] | undefined, scale = 1): string {
    return (list ?? []).map((v) => Math.round(v * scale * 1000) / 1000).join(', ');
  }
  function parsePresets(e: Event, scale: number, min: number, max: number): number[] {
    return (e.currentTarget as HTMLInputElement).value
      .split(/[,\s]+/)
      .map((t) => Number(t.replace('%', '').replace('x', '')))
      .filter((v) => Number.isFinite(v))
      .map((v) => Math.min(max, Math.max(min, v / scale)));
  }
  async function commitPresets(patch: Partial<ScriptSettings['presets']>) {
    if (!settings) return;
    await commit({ presets: { ...settings.presets, ...patch } });
  }

  async function commit(patch: Partial<ScriptSettings>) {
    if (!settings) return;
    saveError = null;
    try {
      await saveScriptSettings({ ...settings, ...patch });
    } catch (e) {
      saveError = String(e);
    }
  }

  async function refreshFolders(folders: string[]) {
    try {
      folderReports = await invoke<FolderReport[]>('script_scan_folders', { folders });
    } catch (e) {
      console.warn('[ScriptsTab] scan failed', e);
    }
  }

  // Rescan only when the folder list itself changes, not on every edit.
  let foldersKey = $derived(settings ? settings.folders.join('\n') : null);
  $effect(() => {
    if (foldersKey !== null) refreshFolders(foldersKey === '' ? [] : foldersKey.split('\n'));
  });

  function reportFor(path: string): FolderReport | undefined {
    return folderReports.find((r) => r.path === path);
  }

  async function addFolder() {
    const path = newFolder.trim();
    if (!settings || !path || settings.folders.includes(path)) return;
    newFolder = '';
    await commit({ folders: [...settings.folders, path] });
  }

  async function removeFolder(path: string) {
    if (!settings) return;
    await commit({ folders: settings.folders.filter((f) => f !== path) });
  }

  async function rescan() {
    if (!settings) return;
    await refreshFolders(settings.folders);
    await invoke('script_rescan');
  }

  async function testConnection() {
    if (!settings || settings.player === 'off') return;
    testing = true;
    testResult = null;
    const vlc = settings.player === 'vlc';
    try {
      const text = await invoke<string>('script_test_connection', {
        player: settings.player,
        host: vlc ? settings.vlcHost : settings.deovrHost,
        port: vlc ? settings.vlcPort : settings.deovrPort,
        password: vlc ? settings.vlcPassword : null
      });
      testResult = { ok: true, text };
    } catch (e) {
      testResult = { ok: false, text: String(e) };
    } finally {
      testing = false;
    }
  }

  function num(e: Event, fallback: number, min: number, max: number): number {
    const v = Number((e.currentTarget as HTMLInputElement).value);
    if (!Number.isFinite(v)) return fallback;
    return Math.min(max, Math.max(min, v));
  }

  function axisSettings(axis: string): ScriptAxisSettings {
    return { ...DEFAULT_AXIS_SETTINGS, ...(settings?.axes[axis] ?? {}) };
  }

  async function setAxisField(axis: string, patch: Partial<ScriptAxisSettings>) {
    if (!settings) return;
    await commit({ axes: { ...settings.axes, [axis]: { ...axisSettings(axis), ...patch } } });
  }

  async function updateMapRow(i: number, patch: Partial<{ suffix: string; axis: string }>) {
    if (!settings) return;
    const axisMap = settings.axisMap.map((r, j) => (j === i ? { ...r, ...patch } : r));
    await commit({ axisMap });
  }

  async function removeMapRow(i: number) {
    if (!settings) return;
    await commit({ axisMap: settings.axisMap.filter((_, j) => j !== i) });
  }

  async function addMapRow() {
    if (!settings) return;
    await commit({ axisMap: [...settings.axisMap, { suffix: '', axis: 'L0' }] });
  }

  // Profiles are switched and managed by the backend (`script_profile`);
  // field edits above go through `commit` and land in the active profile.
  let newProfileName = $state('');
  let profileError = $state<string | null>(null);
  let activeProfileInfo = $derived(status?.profiles.find((p) => p.name === settings?.activeProfile));

  function isBuiltin(name: string): boolean {
    return !!status?.profiles.find((p) => p.name === name)?.builtin;
  }

  async function runProfile(op: ProfileOp, name?: string) {
    profileError = await profileAction(op, name);
  }

  async function saveAsProfile() {
    const name = newProfileName.trim();
    if (!name) return;
    profileError = await profileAction('create', name);
    if (!profileError) newProfileName = '';
  }

  const inputCls = 'px-2 py-1 text-xs bg-muted rounded border border-border';
</script>

{#if !settings}
  <p class="text-xs text-muted-foreground">Loading script settings…</p>
{:else}
  <div class="space-y-4 text-xs">
    <!-- Player -->
    <section class="space-y-2">
      <h3 class="text-sm font-medium">Media player</h3>
      <div class="flex items-center justify-between gap-2">
        <label for="script-player" class="text-xs">Player</label>
        <select
          id="script-player"
          class={inputCls}
          value={settings.player}
          onchange={(e) => commit({ player: (e.currentTarget as HTMLSelectElement).value as ScriptSettings['player'] })}
        >
          <option value="off">Off</option>
          <option value="vlc">VLC (web interface)</option>
          <option value="deovr">DeoVR / HereSphere (remote control)</option>
        </select>
      </div>

      {#if settings.player === 'vlc'}
        <div class="grid grid-cols-[auto_1fr_auto_5rem] items-center gap-2">
          <label for="vlc-host">Host</label>
          <input id="vlc-host" class={inputCls} value={settings.vlcHost}
            onchange={(e) => commit({ vlcHost: (e.currentTarget as HTMLInputElement).value.trim() || '127.0.0.1' })} />
          <label for="vlc-port">Port</label>
          <input id="vlc-port" type="number" class={inputCls} value={settings.vlcPort}
            onchange={(e) => commit({ vlcPort: Math.round(num(e, 8080, 1, 65535)) })} />
          <label for="vlc-pass">Password</label>
          <input id="vlc-pass" type="password" class="{inputCls} col-span-3" value={settings.vlcPassword}
            onchange={(e) => commit({ vlcPassword: (e.currentTarget as HTMLInputElement).value })} />
        </div>
        <p class="text-muted-foreground">
          In VLC: Tools &gt; Preferences &gt; All &gt; Interface &gt; Main interfaces, tick "Web", then set a
          password under Main interfaces &gt; Lua. Restart VLC.
        </p>
      {:else if settings.player === 'deovr'}
        <div class="grid grid-cols-[auto_1fr_auto_5rem] items-center gap-2">
          <label for="deovr-host">Host</label>
          <input id="deovr-host" class={inputCls} value={settings.deovrHost}
            onchange={(e) => commit({ deovrHost: (e.currentTarget as HTMLInputElement).value.trim() || '127.0.0.1' })} />
          <label for="deovr-port">Port</label>
          <input id="deovr-port" type="number" class={inputCls} value={settings.deovrPort}
            onchange={(e) => commit({ deovrPort: Math.round(num(e, 23554, 1, 65535)) })} />
        </div>
        <p class="text-muted-foreground">
          Enable Remote Control in DeoVR. DeoVR may accept only one remote client, so close MultiFunPlayer or the
          bridge if they are connected to the same headset.
        </p>
      {/if}

      {#if settings.player !== 'off'}
        <div class="flex items-center gap-2">
          <Button variant="outline" size="sm" onclick={testConnection} disabled={testing}>
            {testing ? 'Testing…' : 'Test'}
          </Button>
          {#if testResult}
            <span class={testResult.ok ? 'text-green-500' : 'text-destructive'}>{testResult.text}</span>
          {:else if status}
            <span class="text-muted-foreground">Status: {status.link}{status.linkDetail ? ` (${status.linkDetail})` : ''}</span>
          {/if}
        </div>
      {/if}
    </section>

    <!-- Folders -->
    <section class="space-y-2 pt-3 border-t border-border">
      <div class="flex items-center justify-between">
        <h3 class="text-sm font-medium">Script folders</h3>
        <Button variant="ghost" size="sm" onclick={rescan} title="Rescan folders">
          <RefreshCw class="h-3 w-3 mr-1" /> Rescan
        </Button>
      </div>
      <p class="text-muted-foreground">
        Searched (with subfolders) for a script named like the video: exact name first, then ignoring spaces,
        dashes and underscores.
      </p>
      {#each settings.folders as folder (folder)}
        {@const report = reportFor(folder)}
        <div class="flex items-center gap-2">
          <span class="flex-1 truncate font-mono" title={folder}>{folder}</span>
          {#if report?.error}
            <span class="text-destructive">{report.error}</span>
          {:else if report}
            <span class="text-muted-foreground">{report.count} script{report.count === 1 ? '' : 's'}</span>
          {/if}
          <button class="p-0.5 rounded hover:bg-muted" title="Remove folder" onclick={() => removeFolder(folder)}>
            <X class="h-3 w-3" />
          </button>
        </div>
      {/each}
      <div class="flex items-center gap-2">
        <input class="{inputCls} flex-1" placeholder="E:\Games\AO\Estim\scripts" bind:value={newFolder}
          onkeydown={(e) => { if (e.key === 'Enter') addFolder(); }} />
        <Button variant="outline" size="sm" onclick={addFolder}>
          <Plus class="h-3 w-3 mr-1" /> Add
        </Button>
      </div>
    </section>

    <!-- Axis map -->
    <section class="space-y-2 pt-3 border-t border-border">
      <div class="flex items-center justify-between">
        <h3 class="text-sm font-medium">Script names to axes</h3>
        <Button variant="ghost" size="sm" onclick={() => commit({ axisMap: DEFAULT_AXIS_MAP })}>Reset</Button>
      </div>
      <p class="text-muted-foreground">
        <span class="font-mono">video.pitch.funscript</span> has the suffix "pitch". Leave the suffix empty for the
        plain <span class="font-mono">video.funscript</span>. When two rows map to one axis, the upper one wins.
      </p>
      {#each settings.axisMap as row, i (i)}
        <div class="flex items-center gap-2">
          <input class="{inputCls} flex-1 font-mono" placeholder="(no suffix)" value={row.suffix}
            onchange={(e) => updateMapRow(i, { suffix: (e.currentTarget as HTMLInputElement).value.trim().toLowerCase() })} />
          <span class="text-muted-foreground">→</span>
          <select class={inputCls} value={row.axis}
            onchange={(e) => updateMapRow(i, { axis: (e.currentTarget as HTMLSelectElement).value })}>
            {#each SCRIPT_AXES as axis (axis)}
              <option value={axis}>{axis}</option>
            {/each}
          </select>
          <button class="p-0.5 rounded hover:bg-muted" title="Remove row" onclick={() => removeMapRow(i)}>
            <X class="h-3 w-3" />
          </button>
        </div>
      {/each}
      <Button variant="outline" size="sm" onclick={addMapRow}><Plus class="h-3 w-3 mr-1" /> Add row</Button>
    </section>

    <!-- Profiles: named behavior sets -->
    <section class="space-y-2 pt-3 border-t border-border" data-testid="script-profiles">
      <h3 class="text-sm font-medium">Behavior profile</h3>
      <div class="flex items-center gap-2 flex-wrap">
        <select class={inputCls} value={settings.activeProfile} aria-label="Active profile"
          onchange={(e) => runProfile('select', (e.currentTarget as HTMLSelectElement).value)}>
          {#each settings.profiles as p (p.name)}
            <option value={p.name}>{p.name}</option>
          {/each}
        </select>
        <input class="{inputCls} w-32" placeholder="New profile name" bind:value={newProfileName}
          onkeydown={(e) => { if (e.key === 'Enter') saveAsProfile(); }} />
        <Button variant="outline" size="sm" onclick={saveAsProfile} title="Save the current behavior as a new profile">Save as new</Button>
        {#if isBuiltin(settings.activeProfile)}
          <Button variant="ghost" size="sm" onclick={() => runProfile('restore', settings.activeProfile)}
            title="Put this built-in profile back to its shipped values">Restore defaults</Button>
        {/if}
        {#if settings.profiles.length > 1}
          <Button variant="ghost" size="sm" onclick={() => runProfile('delete', settings.activeProfile)}
            title="Delete this profile">Delete</Button>
        {/if}
      </div>
      {#if activeProfileInfo?.description}
        <p class="text-muted-foreground">{activeProfileInfo.description}</p>
      {/if}
      {#if profileError}
        <p class="text-destructive">{profileError}</p>
      {/if}
      <div class="grid grid-cols-[auto_repeat(6,minmax(0,1fr))] items-center gap-x-2 gap-y-1">
        <span></span>
        {#each SCRIPT_AXES as axis (axis)}
          <span class="text-center font-mono text-muted-foreground">{axis}</span>
        {/each}
        <span class="text-muted-foreground" title="Shape blended over the script">Pattern</span>
        {#each SCRIPT_AXES as axis (axis)}
          <select class={inputCls} aria-label="{axis} pattern" value={axisSettings(axis).pattern}
            onchange={(e) => setAxisField(axis, { pattern: (e.currentTarget as HTMLSelectElement).value as PatternKind })}>
            {#each PATTERN_KINDS as k (k)}
              <option value={k}>{k}</option>
            {/each}
          </select>
        {/each}
        <span class="text-muted-foreground" title="As in MultiFunPlayer: 1x is one cycle every 4 s">Speed (x)</span>
        {#each SCRIPT_AXES as axis (axis)}
          <input type="number" step="0.25" class={inputCls} aria-label="{axis} pattern speed" value={axisSettings(axis).patternSpeed}
            onchange={(e) => setAxisField(axis, { patternSpeed: num(e, 1, 0, 40) })} />
        {/each}
        <span class="text-muted-foreground" title="0% is the script alone, 100% the pattern alone">Blend (%)</span>
        {#each SCRIPT_AXES as axis (axis)}
          <input type="number" step="1" class={inputCls} aria-label="{axis} pattern blend" value={Math.round(axisSettings(axis).patternBlend * 100)}
            onchange={(e) => setAxisField(axis, { patternBlend: num(e, 0, 0, 100) / 100 })} />
        {/each}
        <span class="text-muted-foreground" title="Plus plays this axis's script later">Offset (ms)</span>
        {#each SCRIPT_AXES as axis (axis)}
          <input type="number" step="10" class={inputCls} aria-label="{axis} offset" value={axisSettings(axis).offsetMs}
            onchange={(e) => setAxisField(axis, { offsetMs: num(e, 0, -60000, 60000) })} />
        {/each}
      </div>
      <div class="grid grid-cols-[1fr_6rem] items-center gap-2">
        <label for="global-offset">Global offset (ms)</label>
        <input id="global-offset" type="number" step="10" class={inputCls} value={settings.globalOffsetMs}
          onchange={(e) => commit({ globalOffsetMs: num(e, 0, -60000, 60000) })} />
      </div>
    </section>

    <!-- Behavior -->
    <section class="space-y-2 pt-3 border-t border-border">
      <h3 class="text-sm font-medium">Behavior</h3>
      <div class="grid grid-cols-[1fr_6rem] items-center gap-2">
        <label for="seek-ease">Ease time for seeks, starts, resets and release (ms, 0 = off)</label>
        <input id="seek-ease" type="number" step="50" class={inputCls} value={settings.seekEaseMs}
          onchange={(e) => commit({ seekEaseMs: Math.round(num(e, 500, 0, 5000)) })} />
        <label for="max-extrap">Keep running after the last player update (ms, 2000 or more)</label>
        <input id="max-extrap" type="number" step="100" class={inputCls} value={settings.maxExtrapolationMs}
          onchange={(e) => commit({ maxExtrapolationMs: Math.round(num(e, 2000, 2000, 5000)) })} />
        <label for="interp">Interpolation</label>
        <select id="interp" class={inputCls} value={settings.interpolation}
          onchange={(e) => commit({ interpolation: (e.currentTarget as HTMLSelectElement).value as 'pchip' | 'linear' })}>
          <option value="pchip">Smooth (pchip, no overshoot)</option>
          <option value="linear">Linear</option>
        </select>
        <label for="global-step">Global offset step (ms)</label>
        <input id="global-step" type="number" step="5" class={inputCls} value={settings.globalOffsetStepMs}
          onchange={(e) => commit({ globalOffsetStepMs: num(e, 10, 1, 1000) })} />
      </div>
      <div class="grid grid-cols-[auto_repeat(6,minmax(0,1fr))] items-center gap-x-2 gap-y-1 pt-1">
        <span></span>
        {#each SCRIPT_AXES as axis (axis)}
          <span class="text-center font-mono text-muted-foreground">{axis}</span>
        {/each}
        <span class="text-muted-foreground">Offset step (ms)</span>
        {#each SCRIPT_AXES as axis (axis)}
          <input type="number" step="5" class={inputCls} aria-label="{axis} offset step" value={axisSettings(axis).offsetStepMs}
            onchange={(e) => setAxisField(axis, { offsetStepMs: num(e, 10, 1, 1000) })} />
        {/each}
        <span class="text-muted-foreground">Blend step (%)</span>
        {#each SCRIPT_AXES as axis (axis)}
          <input type="number" step="1" class={inputCls} aria-label="{axis} blend step" value={Math.round(axisSettings(axis).blendStep * 100)}
            onchange={(e) => setAxisField(axis, { blendStep: num(e, 2, 1, 50) / 100 })} />
        {/each}
        <span class="text-muted-foreground">Speed step (x)</span>
        {#each SCRIPT_AXES as axis (axis)}
          <input type="number" step="0.05" class={inputCls} aria-label="{axis} speed step" value={axisSettings(axis).speedStep}
            onchange={(e) => setAxisField(axis, { speedStep: num(e, 0.25, 0.01, 10) })} />
        {/each}
      </div>
      <div class="grid grid-cols-[auto_1fr] items-center gap-x-3 gap-y-1 pt-1" data-testid="script-presets">
        <span class="col-span-2 text-muted-foreground">Presets in the Now playing dropdowns (comma separated; also editable there)</span>
        <label for="preset-blend">Blend (%)</label>
        <input id="preset-blend" class={inputCls} value={presetText(settings.presets?.blend, 100)}
          onchange={(e) => commitPresets({ blend: parsePresets(e, 100, 0, 1) })} />
        <label for="preset-speed">Speed (x)</label>
        <input id="preset-speed" class={inputCls} value={presetText(settings.presets?.speed)}
          onchange={(e) => commitPresets({ speed: parsePresets(e, 1, 0, 40) })} />
        <label for="preset-offset">Offsets (ms)</label>
        <input id="preset-offset" class={inputCls} value={presetText(settings.presets?.offsetMs)}
          onchange={(e) => commitPresets({ offsetMs: parsePresets(e, 1, -60000, 60000) })} />
      </div>
      <label class="flex items-center gap-2 pt-1">
        <input type="checkbox" checked={settings.patternsWhilePaused}
          onchange={(e) => commit({ patternsWhilePaused: (e.currentTarget as HTMLInputElement).checked })} />
        <span>Keep patterns running while the video is paused</span>
      </label>
      <label class="flex items-center gap-2">
        <input type="checkbox" checked={settings.patternsWithoutScript}
          onchange={(e) => commit({ patternsWithoutScript: (e.currentTarget as HTMLInputElement).checked })} />
        <span>Run patterns on videos with no matching script</span>
      </label>

    </section>

    {#if saveError}
      <p class="text-destructive">{saveError}</p>
    {/if}
  </div>
{/if}
