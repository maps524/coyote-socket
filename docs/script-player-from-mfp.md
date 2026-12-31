# Moving from MultiFunPlayer to the Coyote Socket script player

Coyote Socket can play funscripts itself, synced to VLC or DeoVR, so
MultiFunPlayer (MFP) does not need to run. This page maps each MFP control you
used to its Coyote Socket equivalent. The worked example is a typical MFP setup:

| Axis | MFP pattern | Speed | Blend | Offset |
|------|-------------|-------|-------|--------|
| L0   | Saw         | 16    | 0%    | 0      |
| L1   | Triangle    | 6     | 100%  | 0      |
| L2   | Saw         | 10    | 100%  | 0      |
| R0   | Sine        | 1     | 0%    | 0      |
| R1   | Triangle    | 1     | 0%    | -0.1 s |
| R2   | Sine        | 16    | 0%    | 0      |

Global offset 0, pchip interpolation, patterns not updated while paused.
These values ship as the **MFP** behavior profile, which is active on first run.

## Where things live

- **Settings > Scripts**: the player (VLC or DeoVR), script folders, the
  suffix-to-axis map, the behavior profile and its per-axis values.
- **Now playing strip** (main window, above the channels): the current video,
  the profile selector, the global offset and, per axis, pattern, blend, speed
  and offset.
- **Settings > Gamepad** and **Settings > Keyboard Shortcuts**: bindings for
  every script action, under "Script Player".

## Linked axis and invert

MFP links one axis to another (R2 follows L0) and can invert the script. Coyote
Socket has no follow-axis feature, because it does not need one: channels read
axes, so point a channel parameter at the axis you want.

- **"R2 is L0 inverted"**: link the channel parameter to **L0** and choose the
  **inverse** curve. Remove the R2 link.
- **Lag between the two** (MFP did this with a different offset on the linked
  axis): use that parameter's **input delay**.
- **Offsets for one axis** still exist (below) when an axis has its own script.

## Offsets

Same sign as MFP: the script is sampled at `position - global - axis offset`,
so a positive offset plays the script later. MFP's R1 offset of -0.1 s is
-100 ms here.

- Global offset: the strip's "Global offset" control, or the field in the
  Scripts tab. Step 10 ms by default (the Scripts tab sets the step).
- Axis offset: the -/+ on each axis row, or the Offset row of the grid.
- Small offset steps apply on the very next tick. In MFP each step restarted a
  4 s resync, which froze the output while you held a button. Here only a big
  jump (over 1.5 s, or a reset) eases.

## Patterns, blend and speed

Each axis can blend a pattern (sine, triangle, saw, square) over its script:
`output = script + (pattern - script) x blend`. Blend 0% is the script alone and
100% is the pattern alone, as in MFP's "motion provider blend". On an axis with
no script, the blend is the pattern's strength.

**Speed means the same number as in MFP.** MFP advances the pattern clock by
`Speed x deltaTime` and runs one cycle every 4 units, so speed 1 is one cycle
every 4 s and speed 16 is 4 cycles a second. Coyote Socket uses the same
definition, so you can copy the speeds across. The default step is 0.25, MFP's
step.

Differences from MFP:

- The shapes start at rest (0) rather than mid-way, so a pattern faded in from
  0% begins at the bottom.
- MFP's Random, DoubleBounce and SharpBounce shapes are not available.
- An axis with a pattern but no script runs only while the video has at least
  one script. "Run patterns on videos with no matching script" turns that off.
- "Keep patterns running while the video is paused" is MFP's "update motion
  provider when paused". It is off in the MFP profile.

## Sync duration and seek ease

MFP's **sync duration** (4 s in the example) eases the output in after a seek,
a play or pause, a script change and also after many setting changes. Coyote
Socket's **seek ease** (500 ms by default) covers seeks, starts after a gap of
over 1 s, resets and pattern-shape changes, and the ramp to 0 when an axis
stops being driven. It does not restart on small steps, which is why holding an
offset or blend button no longer stalls the output. Raise it if 500 ms feels
abrupt; 0 turns easing off.

## Shortcuts and gamepad actions

MFP's shortcut actions map to these Coyote Socket actions, each available for
the global target or any axis:

| MFP action | Coyote Socket action |
|------------|----------------------|
| Axis::ScriptOffset offset / set 0 | Offset Later / Earlier / Reset |
| Global offset | Global Offset Later / Earlier / Reset |
| MotionProviderBlend offset / set 0 | Pattern Blend Up / Down / Reset |
| MotionProvider::Pattern::Speed offset | Pattern Speed Up / Down / Reset |
| MotionProvider::Pattern::Pattern set | Next Pattern Shape |

Plus profile actions: Next Profile, Previous Profile and Profile N.

The MFP gamepad layout is pre-mapped on first run:

| Chord | Action |
|-------|--------|
| RB + RT + right stick up / down | R2 blend +/- 2% |
| LB + LT + right stick up / down | L0 blend +/- 2% |
| RB + RT + right stick right / left | R2 speed +/- 0.25 |
| LB + LT + right stick right / left | L0 speed +/- 0.25 |
| RB + RT + Y / A | R2 offset +/- 0.01 s |
| LB + LT + Y / A | L0 offset +/- 0.01 s |
| RB + LB + Y / A | global offset +/- 0.01 s |
| Back + RB + RT / LB + LT / RB + LB | reset that offset |
| Right stick click + RB + RT / LB + LT | reset that blend |

Stick chords scale with deflection and repeat while held; button chords repeat
after the repeat delay. A chord you already used for something else is left
alone and listed in the Gamepad tab as not pre-mapped. While a chord is held, a
single-button binding on one of its buttons (for example Help on Back) does not
also fire.

Keyboard keys for these actions are set in the Keyboard Shortcuts tab. A key
already used by a channel shortcut keeps its channel meaning.

## Profiles

MFP keeps one configuration. Coyote Socket keeps named **behavior profiles**:
per-axis offset, pattern, speed and blend, the global offset, seek ease and the
two pattern switches. Edits go into the active profile and are saved. Switch
with the selector in the strip or the Scripts tab, or with the profile actions;
a switch eases the output to the new behavior.

Shipped profiles:

- **MFP**: the example above.
- **Script pure**: scripts exactly as written, no patterns or offsets.
- **Drift**: a slow sine under the stroke script for a less mechanical feel.
- **Pulse**: a light once-a-second square beat over the stroke script.

"Save as new" copies the current behavior into a new profile. "Restore
defaults" puts a shipped profile back to its original values.
