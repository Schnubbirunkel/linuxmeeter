<script lang="ts">
  /** Light behind the strips ("RGB night"): one soft column per strip, brighter
   *  with its level. A tiny canvas scaled up, redrawn ten times a second and
   *  only while the meters move. */
  import { onMount } from "svelte";
  import type { MeterKey } from "../lib/types";
  import { getMeter, registerScene } from "../lib/state/meters";

  let canvas: HTMLCanvasElement;
  const SCALE = 8;

  onMount(() => {
    const rack = canvas.parentElement!;
    const ctx = canvas.getContext("2d", { alpha: false })!;
    let strips: { x: number; hue: number; key: MeterKey }[] = [];
    let t = 0;
    let last = performance.now();

    const draw = (now: number) => {
      t += Math.min(0.2, (now - last) / 1000);
      last = now;
      const { width: w, height: h } = canvas;
      ctx.globalCompositeOperation = "source-over";
      ctx.fillStyle = "#050508";
      ctx.fillRect(0, 0, w, h);
      ctx.globalCompositeOperation = "lighter";
      strips.forEach(({ x, hue, key }, i) => {
        const level = Math.max(0, (Math.max(...getMeter(key).peak) + 60) / 60);
        const wave = 0.5 + 0.5 * Math.sin(t * 1.7 - i * 0.7);
        const alpha = 0.22 + 0.25 * wave + 0.45 * level * level;
        const g = ctx.createLinearGradient(x - 14, 0, x + 14, 0);
        g.addColorStop(0, `hsla(${hue}, 100%, 58%, 0)`);
        g.addColorStop(0.3, `hsla(${hue}, 100%, 58%, ${alpha})`);
        g.addColorStop(0.7, `hsla(${hue}, 100%, 58%, ${alpha})`);
        g.addColorStop(1, `hsla(${hue}, 100%, 58%, 0)`);
        ctx.fillStyle = g;
        ctx.fillRect(x - 14, 0, 28, h);
      });
      // Darker towards the top, where the group labels are.
      ctx.globalCompositeOperation = "source-over";
      const shade = ctx.createLinearGradient(0, 0, 0, h * 0.3);
      shade.addColorStop(0, "rgba(5, 5, 8, 0.9)");
      shade.addColorStop(1, "rgba(5, 5, 8, 0)");
      ctx.fillStyle = shade;
      ctx.fillRect(0, 0, w, h * 0.3);
      return false;
    };

    const measure = () => {
      const r = rack.getBoundingClientRect();
      const [w, h] = [Math.ceil(r.width / SCALE), Math.ceil(r.height / SCALE)];
      if (canvas.width !== w) canvas.width = w;
      if (canvas.height !== h) canvas.height = h;
      strips = Array.from(rack.querySelectorAll<HTMLElement>("[data-meter]"), (el) => {
        const s = el.getBoundingClientRect();
        return {
          x: (s.left + s.width / 2 - r.left) / SCALE,
          hue: Number(el.style.getPropertyValue("--hue")),
          key: el.dataset.meter as MeterKey,
        };
      });
      draw(performance.now());
    };
    measure();
    const ro = new ResizeObserver(measure);
    for (const el of [rack, ...rack.querySelectorAll(".group")]) ro.observe(el);
    const stop = matchMedia("(prefers-reduced-motion: reduce)").matches ? () => {} : registerScene(draw, 100);
    return () => {
      ro.disconnect();
      stop();
    };
  });
</script>

<canvas bind:this={canvas} aria-hidden="true"></canvas>

<style>
  canvas {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
  }
</style>
