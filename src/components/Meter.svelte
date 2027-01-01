<script lang="ts">
  import { onMount } from "svelte";
  import type { MeterKey } from "../lib/types";
  import { ui } from "../lib/state/ui.svelte";
  import { litSegments, themeOf } from "../lib/themes";
  import { clearAllClips, clearClip, getMeter, markDirty, registerRenderer } from "../lib/state/meters";

  interface Props {
    key: MeterKey;
    /** Channel colour, for the themes that use one. */
    hue?: number;
  }
  let { key, hue = 0 }: Props = $props();

  let canvas: HTMLCanvasElement;

  const CLIP_H = 4;
  const GAP = 2;
  // Fixed for this instance: a theme change rebuilds the rack.
  const segments = themeOf(ui.theme).meter;
  const W = segments?.width ?? 10;

  let colors = {
    trough: "#0A0B0D",
    green: "#2BD96A",
    amber: "#F5B800",
    red: "#FF453A",
    hold: "rgba(255,255,255,0.85)",
    clip: "#FF2E43",
    clipOff: "rgba(255,255,255,0.05)",
    tick: "rgba(255,255,255,0.06)",
  };

  function readColors() {
    const css = getComputedStyle(canvas);
    const line = css.getPropertyValue("--line").trim();
    colors = {
      trough: css.getPropertyValue("--bg-0").trim(),
      green: css.getPropertyValue("--meter-green").trim(),
      amber: css.getPropertyValue("--meter-amber").trim(),
      red: css.getPropertyValue("--meter-red").trim(),
      hold: css.getPropertyValue("--meter-peak").trim(),
      clip: css.getPropertyValue("--clip").trim(),
      clipOff: `rgba(${line},0.05)`,
      tick: `rgba(${line},0.06)`,
    };
  }

  function zoneColor(db: number): string {
    return db >= -6 ? colors.red : db >= -18 ? colors.amber : colors.green;
  }

  onMount(() => {
    readColors();
    const dpr = window.devicePixelRatio || 1;
    const ctx = canvas.getContext("2d", { alpha: false })!;
    const state = getMeter(key);

    // Segmented themes: every segment lit / unlit, painted once per size.
    let columns: { lit: HTMLCanvasElement; unlit: HTMLCanvasElement; n: number; h: number } | undefined;
    const paintColumns = () => {
      if (!segments) return;
      const { column, pitch, paint } = segments;
      const barTop = CLIP_H + GAP;
      const barH = canvas.height / dpr - barTop;
      const n = Math.max(1, Math.floor(barH / pitch));
      const h = barH / n;
      const accent = getComputedStyle(canvas).getPropertyValue("--accent").trim();
      const layer = (lit: boolean) => {
        const c = document.createElement("canvas");
        c.width = canvas.width;
        c.height = canvas.height;
        const cx = c.getContext("2d")!;
        cx.scale(dpr, dpr);
        cx.fillStyle = colors.trough;
        cx.fillRect(0, 0, W, canvas.height / dpr);
        for (let ch = 0; ch < 2; ch++)
          for (let i = 0; i < n; i++)
            paint(cx, {
              x: ch * (W - column),
              y: barTop + barH - (i + 1) * h,
              w: column,
              h,
              db: -60 + (60 * (i + 0.5)) / n,
              lit,
              hue,
              accent,
            });
        return c;
      };
      columns = { lit: layer(true), unlit: layer(false), n, h };
    };
    const drawColumns = (H: number) => {
      const { lit, unlit, n, h } = columns!;
      const colW = W / 2;
      ctx.drawImage(unlit, 0, 0, W, H);
      const copy = (ch: number, from: number, count: number) => {
        const y = H - (from + count) * h;
        ctx.drawImage(lit, ch * colW * dpr, y * dpr, colW * dpr, count * h * dpr, ch * colW, y, colW, count * h);
      };
      for (let ch = 0; ch < 2; ch++) {
        const level = litSegments(state.peak[ch]!, n);
        const hold = litSegments(state.hold[ch]!, n);
        if (level > 0) copy(ch, 0, level);
        if (hold > level) copy(ch, hold - 1, 1);
      }
    };

    // Backing store follows the rendered size (height is flexible).
    // Resizing the backing store clears it, so the meter owes a repaint even
    // if its values have not moved.
    const resize = () => {
      canvas.width = Math.round(W * dpr);
      canvas.height = Math.max(1, Math.round(canvas.clientHeight * dpr));
      paintColumns();
      markDirty(key);
    };
    resize();
    const ro = new ResizeObserver(resize);
    ro.observe(canvas);

    let visible = true;
    const io = new IntersectionObserver((entries) => {
      const now = entries[0]?.isIntersecting ?? true;
      // Draws are skipped while off-screen, so coming back owes a repaint.
      if (now && !visible) markDirty(key);
      visible = now;
    });
    io.observe(canvas);

    const draw = () => {
      if (!visible) return;
      const H = canvas.height / dpr;
      const barTop = CLIP_H + GAP;
      const barH = H - barTop;
      const yFor = (db: number) => barTop + (1 - Math.max(0, Math.min(1, (db + 60) / 60))) * barH;
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      const drawClip = () => {
        ctx.fillStyle = state.clip ? colors.clip : colors.clipOff;
        ctx.fillRect(0, 0, W, CLIP_H);
        // Below the clip point the same lamp glows with the signal.
        if (!state.clip) {
          ctx.globalAlpha = Math.max(0, Math.min(1, (Math.max(...state.peak) + 60) / 60)) ** 2 * 0.9;
          ctx.fillStyle = colors.green;
          ctx.fillRect(0, 0, W, CLIP_H);
          ctx.globalAlpha = 1;
        }
      };
      if (columns) {
        drawColumns(H);
        drawClip();
        return;
      }
      ctx.fillStyle = colors.trough;
      ctx.fillRect(0, 0, W, H);
      ctx.fillStyle = colors.tick;
      for (const t of [-6, -18, -40]) ctx.fillRect(0, Math.round(yFor(t)), W, 1);

      for (let ch = 0; ch < 2; ch++) {
        const x = ch * 6;
        const rms = state.rms[ch]!;
        const peak = state.peak[ch]!;
        const hold = state.hold[ch]!;
        const zones: Array<[number, number, string]> = [
          [-60, -18, colors.green],
          [-18, -6, colors.amber],
          [-6, 0, colors.red],
        ];
        ctx.globalAlpha = 0.9;
        for (const [lo, hi, col] of zones) {
          const top = Math.min(hi, rms);
          if (top > lo) {
            ctx.fillStyle = col;
            ctx.fillRect(x, yFor(top), 4, yFor(lo) - yFor(top));
          }
        }
        ctx.globalAlpha = 1;
        if (peak > -60) {
          ctx.fillStyle = zoneColor(peak);
          ctx.fillRect(x, Math.round(yFor(peak)) - 1, 4, 2);
        }
        if (hold > -59) {
          ctx.fillStyle = colors.hold;
          ctx.fillRect(x, Math.round(yFor(hold)), 4, 1);
        }
      }

      drawClip();
    };

    const unregister = registerRenderer(key, draw);
    return () => {
      unregister();
      io.disconnect();
      ro.disconnect();
    };
  });

  function onclick(e: MouseEvent) {
    if (e.altKey) clearAllClips();
    else clearClip(key);
  }
</script>

<div class="meter" style:width="{W}px">
  <canvas bind:this={canvas} {onclick} title="Click to clear clip (Alt: clear all)"></canvas>
</div>

<style>
  /* A canvas is a replaced element: its width/height *attributes* are an
     intrinsic aspect ratio. Since the backing store tracks the rendered height
     (10 × N), a `height: 100%` canvas resolving that percentage against an
     indefinite height falls back to the ratio and reports ~N px of min-content
     — which ratchets the strip taller than the rack on every resize until the
     bottom rows are clipped. The wrapper owns the layout box and the canvas is
     taken out of flow, so the backing store can never feed back into layout. */
  .meter {
    position: relative;
    width: 10px;
    height: 100%;
    min-height: var(--fader-h);
    flex: none;
  }
  canvas {
    position: absolute;
    left: 0;
    top: 0;
    /* Explicit, not `inset: 0` — insets do not stretch a replaced element,
       which would leave the canvas at its intrinsic 150px. */
    width: 100%;
    height: 100%;
    display: block;
  }
</style>
