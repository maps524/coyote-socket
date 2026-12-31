<script lang="ts" module>
  /** Line colors, shared with the legend in NowPlaying. */
  export const TRACE_COLORS = {
    script: 'hsl(200, 80%, 60%)',
    pattern: 'hsl(38, 92%, 58%)',
    out: 'hsl(150, 70%, 52%)'
  } as const;
</script>

<script lang="ts">
  /**
   * Scrolling per-axis trace for the script player: the script value, the
   * pattern value and the blended output the backend wrote, over the last
   * few seconds. Input-driven sibling of the Input Monitor's OUTPUT (Device)
   * chart (WaveformChart.svelte): same canvas, colors and grid, drawn every
   * animation frame from `traceBuffer` so it scrolls at frame rate even
   * though samples arrive in ~30 batches a second.
   */
  import { onMount, onDestroy } from 'svelte';
  import { traceBuffer, TRACE_WINDOW_MS, TRACE_LOOKAHEAD_MS } from '$lib/stores/scriptPlayer';

  interface Props {
    axis: string;
    height?: number;
    windowMs?: number;
  }

  let { axis, height = 40, windowMs = TRACE_WINDOW_MS }: Props = $props();

  /** Draw this far behind "now" so the newest batch has always arrived. */
  const DRAW_DELAY_MS = 60;
  /** A hole longer than this (pause, release) breaks the line. */
  const GAP_MS = 150;
  const gridColor = 'hsl(240, 10%, 20%)';
  const bgColor = 'hsl(240, 10%, 8%)';
  const aheadBgColor = 'hsl(240, 10%, 12%)';
  const nowLineColor = 'hsl(0, 0%, 85%)';
  /** Ahead (predicted) lines are dashed and this much dimmer. */
  const AHEAD_ALPHA = 0.55;

  let container: HTMLDivElement = $state()!;
  let canvas: HTMLCanvasElement = $state()!;
  let ctx: CanvasRenderingContext2D | null = null;
  let frame: number | null = null;
  let resize: ResizeObserver | null = null;
  let cssWidth = 0;
  let idleDrawn = false;

  function fitCanvas() {
    if (!canvas || !container) return;
    const dpr = window.devicePixelRatio || 1;
    cssWidth = container.clientWidth;
    canvas.width = Math.max(1, Math.round(cssWidth * dpr));
    canvas.height = Math.max(1, Math.round(height * dpr));
    ctx = canvas.getContext('2d');
    ctx?.setTransform(dpr, 0, 0, dpr, 0, 0);
    idleDrawn = false;
  }

  $effect(() => {
    void height;
    fitCanvas();
  });

  onMount(() => {
    resize = new ResizeObserver(() => fitCanvas());
    resize.observe(container);
    fitCanvas();
    frame = requestAnimationFrame(render);
  });

  onDestroy(() => {
    resize?.disconnect();
    if (frame !== null) cancelAnimationFrame(frame);
  });

  /** Pixels per ms and the x of "now" (LOOKAHEAD in from the right). */
  function geometry(w: number) {
    const pxPerMs = w / windowMs;
    return { pxPerMs, nowX: w - TRACE_LOOKAHEAD_MS * pxPerMs };
  }

  function drawGrid(w: number, h: number) {
    if (!ctx) return;
    const { pxPerMs, nowX } = geometry(w);
    ctx.fillStyle = bgColor;
    ctx.fillRect(0, 0, w, h);
    // "Coming up" zone, right of the now line.
    ctx.fillStyle = aheadBgColor;
    ctx.fillRect(nowX, 0, w - nowX, h);
    ctx.strokeStyle = gridColor;
    ctx.lineWidth = 0.5;
    // One vertical marker per second, anchored on now.
    for (let t = -TRACE_LOOKAHEAD_MS; t <= windowMs; t += 1000) {
      const x = nowX - t * pxPerMs;
      if (x < 0 || x > w) continue;
      ctx.beginPath();
      ctx.moveTo(x, 0);
      ctx.lineTo(x, h);
      ctx.stroke();
    }
    for (const pct of [0.25, 0.5, 0.75]) {
      ctx.beginPath();
      ctx.moveTo(0, h * pct);
      ctx.lineTo(w, h * pct);
      ctx.stroke();
    }
  }

  const PAD = 1;
  const yOf = (v: number, h: number) => PAD + (1 - Math.min(1, Math.max(0, v))) * (h - 2 * PAD);

  /**
   * Stroke one series. `shiftMs` moves every sample in time (the ahead
   * values belong at t + LOOKAHEAD); the caller clips to its zone.
   */
  function drawLine(
    t: number[],
    values: (number | null)[],
    from: number,
    now: number,
    w: number,
    h: number,
    color: string,
    width: number,
    shiftMs: number,
    alphaAt?: (i: number) => number
  ) {
    if (!ctx) return;
    const { pxPerMs, nowX } = geometry(w);
    ctx.strokeStyle = color;
    ctx.lineWidth = width;
    ctx.lineJoin = 'round';
    let open = false;
    let prevT = -Infinity;
    let prevAlpha = -1;
    for (let i = from; i < t.length; i++) {
      const v = values[i];
      if (v === null || t[i] - prevT > GAP_MS) {
        if (open) ctx.stroke();
        open = false;
      }
      prevT = t[i];
      if (v === null) continue;
      const alpha = alphaAt ? alphaAt(i) : 1;
      const x = nowX - (now - (t[i] + shiftMs)) * pxPerMs;
      if (open && alpha !== prevAlpha) {
        // Alpha changed (blend went to or from 0): restart the segment.
        ctx.lineTo(x, yOf(v, h));
        ctx.stroke();
        open = false;
      }
      if (!open) {
        ctx.globalAlpha = alpha;
        ctx.beginPath();
        ctx.moveTo(x, yOf(v, h));
        open = true;
        prevAlpha = alpha;
      } else {
        ctx.lineTo(x, yOf(v, h));
      }
    }
    if (open) ctx.stroke();
    ctx.globalAlpha = 1;
  }

  function render() {
    frame = requestAnimationFrame(render);
    if (!ctx || cssWidth === 0) return;
    const w = cssWidth;
    const h = height;
    const now = performance.now() - DRAW_DELAY_MS;
    const tr = traceBuffer.get(axis);
    const oldest = now - windowMs - GAP_MS;
    const hasData = !!tr && tr.t.length > 0 && tr.t[tr.t.length - 1] >= now - TRACE_LOOKAHEAD_MS - GAP_MS;
    if (!hasData) {
      // Nothing recent: draw the empty grid once, then stay idle.
      if (!idleDrawn) {
        drawGrid(w, h);
        idleDrawn = true;
      }
      return;
    }
    idleDrawn = false;
    drawGrid(w, h);
    const { nowX } = geometry(w);
    // First sample in view (binary search; times are increasing).
    let lo = 0;
    let hi = tr.t.length;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (tr.t[mid] < oldest) lo = mid + 1;
      else hi = mid;
    }
    const from = Math.max(0, lo - 1);
    // Pattern is faint while it is not blended in (it shows what would mix).
    const patAlpha = (k: number) => (i: number) => (tr.blend[i] > 0 ? 1 : 0.3) * k;

    // Past: up to the now line, never into it.
    ctx.save();
    ctx.beginPath();
    ctx.rect(0, 0, nowX, h);
    ctx.clip();
    drawLine(tr.t, tr.pattern, from, now, w, h, TRACE_COLORS.pattern, 1.25, 0, patAlpha(1));
    drawLine(tr.t, tr.script, from, now, w, h, TRACE_COLORS.script, 1.25, 0);
    drawLine(tr.t, tr.out, from, now, w, h, TRACE_COLORS.out, 2, 0);
    ctx.restore();

    // Coming up: each sample's prediction, dashed and dimmer, right of now.
    ctx.save();
    ctx.beginPath();
    ctx.rect(nowX, 0, w - nowX, h);
    ctx.clip();
    ctx.setLineDash([3, 3]);
    drawLine(tr.t, tr.patternAhead, from, now, w, h, TRACE_COLORS.pattern, 1.25, TRACE_LOOKAHEAD_MS, patAlpha(AHEAD_ALPHA));
    drawLine(tr.t, tr.scriptAhead, from, now, w, h, TRACE_COLORS.script, 1.25, TRACE_LOOKAHEAD_MS, () => AHEAD_ALPHA);
    drawLine(tr.t, tr.outAhead, from, now, w, h, TRACE_COLORS.out, 2, TRACE_LOOKAHEAD_MS, () => AHEAD_ALPHA);
    ctx.restore();

    // The now line, with a dot at the latest output at or before now.
    ctx.strokeStyle = nowLineColor;
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.moveTo(nowX, 0);
    ctx.lineTo(nowX, h);
    ctx.stroke();
    let last = tr.t.length - 1;
    while (last >= 0 && tr.t[last] > now) last--;
    if (last >= 0 && now - tr.t[last] <= GAP_MS) {
      ctx.fillStyle = TRACE_COLORS.out;
      ctx.beginPath();
      ctx.arc(nowX, yOf(tr.out[last], h), 3, 0, Math.PI * 2);
      ctx.fill();
    }
  }
</script>

<div
  bind:this={container}
  class="trace-container"
  style="height: {height}px"
  data-testid="now-playing-trace-{axis}"
  title="{axis}: the last {Math.round((windowMs - TRACE_LOOKAHEAD_MS) / 1000)} s up to the now line, and the next {Math.round(TRACE_LOOKAHEAD_MS / 1000)} s predicted (dashed). Script (blue), pattern (amber, faint when not blended in), output (green)"
>
  <canvas bind:this={canvas} style="width: 100%; height: {height}px"></canvas>
</div>

<style>
  .trace-container {
    width: 100%;
    border-radius: 4px;
    overflow: hidden;
  }

  canvas {
    display: block;
  }
</style>
