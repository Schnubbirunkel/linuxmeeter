<script lang="ts">
  /** The extra display some themes put at the top of a strip: a VU needle or
   *  a spectrum. Drawn by the shared meter loop. */
  import type { MeterKey } from "../lib/types";
  import { BAND_ROWS, bandRow, getMeter, registerRenderer, vuDeflection, VU_REF_DB } from "../lib/state/meters";
  import { ui } from "../lib/state/ui.svelte";
  import { themeOf } from "../lib/themes";

  interface Props {
    key: MeterKey;
  }
  let { key }: Props = $props();
  let kind = $derived(themeOf(ui.theme).display);

  const H = 58;
  const BANDS = 11;
  let canvas = $state<HTMLCanvasElement>();

  /** A blank canvas of the same size, for what does not change per frame. */
  function layer(w: number, dpr: number): [HTMLCanvasElement, CanvasRenderingContext2D] {
    const c = document.createElement("canvas");
    c.width = w * dpr;
    c.height = H * dpr;
    const ctx = c.getContext("2d")!;
    ctx.scale(dpr, dpr);
    return [c, ctx];
  }

  function spectrum(ctx: CanvasRenderingContext2D, w: number, dpr: number): () => void {
    const s = getMeter(key);
    const colW = (w - 12) / BANDS;
    const rowH = (H - 8) / BAND_ROWS;
    const paint = (c: CanvasRenderingContext2D, lit: boolean) => {
      c.fillStyle = "#080c0d";
      c.fillRect(0, 0, w, H);
      for (let b = 0; b < BANDS; b++)
        for (let r = 0; r < BAND_ROWS; r++) {
          c.fillStyle = r > 7 ? (lit ? "#ff6a3a" : "#26150f") : lit ? "#7df7e6" : "#10211e";
          c.fillRect(6 + b * colW, H - 4 - (r + 1) * rowH, colW - 2, rowH - 1.6);
        }
    };
    const [on, onCtx] = layer(w, dpr);
    const [off, offCtx] = layer(w, dpr);
    paint(onCtx, true);
    paint(offCtx, false);
    return () => {
      ctx.drawImage(off, 0, 0, w, H);
      for (let b = 0; b < BANDS; b++) {
        const h = bandRow(s.bands[b] ?? -90) * rowH;
        if (h === 0) continue;
        const x = 6 + b * colW;
        const y = H - 4 - h;
        ctx.drawImage(on, x * dpr, y * dpr, colW * dpr, h * dpr, x, y, colW, h);
      }
    };
  }

  function vu(ctx: CanvasRenderingContext2D, w: number, dpr: number): () => void {
    const s = getMeter(key);
    const cx = w / 2;
    const cy = H + 22;
    const R = 61;
    const angle = (v: number) => -Math.PI / 2 + (v - 0.5) * 1.28;
    const at = (units: number) => angle(vuDeflection(VU_REF_DB + units));
    const [face, f] = layer(w, dpr);
    const light = f.createRadialGradient(cx, H, 6, cx, H, w * 0.75);
    light.addColorStop(0, "#fff0bd");
    light.addColorStop(0.6, "#f6d58c");
    light.addColorStop(1, "#c9944a");
    f.fillStyle = "#0f1112";
    f.fillRect(0, 0, w, H);
    f.fillStyle = light;
    f.fillRect(3, 3, w - 6, H - 6);
    const arc = (r: number, a: number, b: number, width: number, color: string) => {
      f.lineWidth = width;
      f.strokeStyle = color;
      f.beginPath();
      f.arc(cx, cy, r, a, b);
      f.stroke();
    };
    arc(R, angle(0), at(0), 1.2, "#2a2016");
    arc(R + 0.8, at(0), angle(1), 3, "#bd2a1e");
    f.textAlign = "center";
    f.font = '600 9px "Barlow Condensed", sans-serif';
    for (const units of [-20, -10, -5, -3, 0, 3]) {
      const a = at(units);
      const [c, n] = [Math.cos(a), Math.sin(a)];
      f.strokeStyle = f.fillStyle = units >= 0 ? "#a82116" : "#2a2016";
      f.lineWidth = 1.2;
      f.beginPath();
      f.moveTo(cx + c * R, cy + n * R);
      f.lineTo(cx + c * (R + 4), cy + n * (R + 4));
      f.stroke();
      f.fillText(String(Math.abs(units)), cx + c * (R + 9), cy + n * (R + 9) + 3);
    }
    f.fillStyle = "#2a2016";
    f.font = '600 12px "Barlow Condensed", sans-serif';
    f.fillText("VU", cx, H - 13);
    return () => {
      ctx.drawImage(face, 0, 0, w, H);
      ctx.save();
      ctx.beginPath();
      ctx.rect(3, 3, w - 6, H - 6);
      ctx.clip();
      const a = angle(0.02 + s.vu * 0.98);
      const [c, n] = [Math.cos(a), Math.sin(a)];
      for (const [d, color] of [
        [2, "rgba(60,35,5,0.25)"],
        [0, "#15100a"],
      ] as const) {
        ctx.lineWidth = 1.4;
        ctx.strokeStyle = color;
        ctx.beginPath();
        ctx.moveTo(cx + d, cy + d);
        ctx.lineTo(cx + c * (R + 3) + d, cy + n * (R + 3) + d);
        ctx.stroke();
      }
      ctx.restore();
    };
  }

  $effect(() => {
    if (!canvas || !kind) return;
    const el = canvas;
    const k = kind;
    let stop: (() => void) | undefined;
    let gone = false;
    const start = () => {
      if (gone) return;
      const dpr = window.devicePixelRatio || 1;
      const w = el.clientWidth;
      el.width = w * dpr;
      el.height = H * dpr;
      const ctx = el.getContext("2d")!;
      ctx.scale(dpr, dpr);
      stop?.();
      stop = registerRenderer(key, k === "vu" ? vu(ctx, w, dpr) : spectrum(ctx, w, dpr));
    };
    start();
    // The VU face is lettered once, so it has to wait for its font.
    if (k === "vu") void document.fonts.load('600 9px "Barlow Condensed"').then(start, () => {});
    return () => {
      gone = true;
      stop?.();
    };
  });
</script>

{#if kind}
  <canvas
    class="display"
    bind:this={canvas}
    title={kind === "vu" ? `VU meter: average loudness, 0 VU = ${VU_REF_DB} dBFS` : "Spectrum after this channel's fader: 40 Hz to 16 kHz"}
  ></canvas>
{/if}

<style>
  .display {
    flex: none;
    display: block;
    width: 100%;
    height: 58px;
  }
</style>
