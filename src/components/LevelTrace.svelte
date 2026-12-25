<script lang="ts">
  /** The loudest output over the last seconds, as a scrolling trace, and the
   *  prompt's cursor. Runs with the meters: in silence the trace scrolls out
   *  and both stop. */
  import { onMount } from "svelte";
  import type { MeterKey } from "../lib/types";
  import { mixer } from "../lib/state/mixer.svelte";
  import { getMeter, registerScene } from "../lib/state/meters";

  const W = 200;
  const H = 26;
  const STEP = 2;
  let canvas: HTMLCanvasElement;
  let cursor: HTMLSpanElement;

  onMount(() => {
    if (matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    const dpr = window.devicePixelRatio || 1;
    canvas.width = W * dpr;
    canvas.height = H * dpr;
    const ctx = canvas.getContext("2d")!;
    ctx.scale(dpr, dpr);
    const color = getComputedStyle(canvas).getPropertyValue("--accent").trim();
    const history: number[] = new Array(W / STEP).fill(0);
    let n = 0;
    return registerScene(() => {
      const peak = Math.max(-90, ...mixer.buses.map((b) => Math.max(...getMeter(`b:${b.id}` as MeterKey).peak)));
      history.shift();
      history.push(peak <= -60 ? 0 : Math.pow(10, peak / 26));
      const busy = history.some((v) => v > 0);
      // The mirrored envelope, as a sound editor shows it.
      ctx.clearRect(0, 0, W, H);
      ctx.fillStyle = color;
      history.forEach((v, i) => {
        const h = Math.max(1, v * (H - 2));
        ctx.fillRect(i * STEP, (H - h) / 2, 1.2, h);
      });
      cursor.style.opacity = busy && Math.floor(n++ / 6) % 2 ? "0" : "1";
      return busy;
    }, 100);
  });
</script>

<span class="cursor" bind:this={cursor}></span>
<canvas bind:this={canvas} title="Loudest output, last 10 seconds"></canvas>

<style>
  .cursor {
    width: 9px;
    height: 16px;
    background: var(--accent);
    margin-left: -6px;
  }
  canvas {
    width: 200px;
    height: 26px;
  }
</style>
