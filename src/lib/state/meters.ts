/** Non-reactive meter pipeline — the performance keystone.
 *
 * Meter data NEVER touches Svelte reactive state: backend frames land in a
 * plain Map, one shared requestAnimationFrame loop advances ballistics
 * (attack/decay smoothing, peak-hold, clip latch) and calls each registered
 * canvas renderer. Backend sends ~30 fps; the loop interpolates to display
 * refresh.
 *
 * The loop is idle-driven, because a mixer sitting in the tray is the normal
 * case and each canvas repaint is a full Skia GPU pass:
 *
 *   - it never runs faster than MAX_FPS, however fast the display refreshes;
 *   - it redraws only the meters whose displayed values actually moved;
 *   - once nothing is moving it stops entirely, and `ingestFrame` restarts it
 *     when a target changes;
 *   - it does not run while the window is minimized or in the tray.
 *
 * Changes below EPSILON_DB cannot move a meter by a whole pixel, so they are
 * absorbed rather than drawn — that is what lets a silent or steady signal
 * settle to zero redraws instead of jittering along the noise floor.
 */
import type { MeterFrame, MeterKey } from "../types";

export interface MeterState {
  /** Latest backend targets, dBFS. */
  targetPeak: [number, number];
  targetRms: [number, number];
  /** Display values after ballistics. */
  peak: [number, number];
  rms: [number, number];
  hold: [number, number];
  holdAt: [number, number];
  clip: boolean;
  /** VU needle deflection, 0..1 (+3 VU). Only moves while `setVu(true)`. */
  vu: number;
  /** Spectrum: latest target and displayed level per band, dBFS. Empty without one. */
  bandTargets: number[];
  bands: number[];
  /** Display values moved since this meter was last drawn. */
  dirty: boolean;
}

const SILENT = -90;

/** Displayed meters span 60 dB over ~150 px, so 0.1 dB is comfortably
 *  sub-pixel: below this a change is invisible and not worth a repaint. */
const EPSILON_DB = 0.1;

/** The engine drains meters at 30 Hz, so drawing faster than that only
 *  interpolates between frames that already arrived — it invents no new
 *  information and costs a Skia pass per canvas per frame. Matching the
 *  backend rate measured ~2x cheaper than 60 fps with signal on every strip. */
const MAX_FPS = 30;
const MIN_FRAME_MS = 1000 / MAX_FPS - 1;

function newMeterState(): MeterState {
  return {
    targetPeak: [SILENT, SILENT],
    targetRms: [SILENT, SILENT],
    peak: [SILENT, SILENT],
    rms: [SILENT, SILENT],
    hold: [SILENT, SILENT],
    holdAt: [0, 0],
    clip: false,
    vu: 0,
    bandTargets: [],
    bands: [],
    // A fresh canvas is blank, so the first tick must paint it.
    dirty: true,
  };
}

const states = new Map<MeterKey, MeterState>();
const renderers = new Map<MeterKey, Set<() => void>>();

/** Decoration driven by the meter loop (glow, level trace): it runs only while
 *  the loop does, at its own slower rate, and returns true while it still
 *  needs the loop to go on. */
interface Scene {
  draw: (now: number) => boolean;
  everyMs: number;
  last: number;
  busy: boolean;
}
const scenes = new Set<Scene>();

export function registerScene(draw: (now: number) => boolean, everyMs: number): () => void {
  const scene: Scene = { draw, everyMs, last: performance.now(), busy: false };
  scenes.add(scene);
  scene.busy = draw(scene.last);
  startLoop();
  return () => scenes.delete(scene);
}

/** Needles cost extra repaints, so they move only for the theme that shows them. */
let vuOn = false;
export function setVu(on: boolean): void {
  vuOn = on;
}

/** 0 VU sits at this RMS level. */
export const VU_REF_DB = -14;
/** Deflection is linear in voltage, with +3 VU at full scale. */
export function vuDeflection(rmsDb: number): number {
  return Math.min(1, Math.pow(10, (rmsDb - VU_REF_DB - 3) / 20));
}

/** The spectrum display has ten rows over 50 dB: finer changes are invisible. */
export const BAND_ROWS = 10;
export function bandRow(db: number): number {
  return Math.max(0, Math.min(BAND_ROWS, Math.ceil((db + 60) / 5)));
}

export function getMeter(key: MeterKey): MeterState {
  let s = states.get(key);
  if (!s) {
    s = newMeterState();
    states.set(key, s);
  }
  return s;
}

/** Force a repaint of one meter — used when its canvas backing store is
 *  resized, which clears it. */
export function markDirty(key: MeterKey): void {
  const s = states.get(key);
  if (s) s.dirty = true;
  startLoop();
}

export function clearClip(key: MeterKey): void {
  const s = states.get(key);
  if (s && s.clip) {
    s.clip = false;
    s.dirty = true;
    startLoop();
  }
}

export function clearAllClips(): void {
  for (const s of states.values()) {
    if (s.clip) {
      s.clip = false;
      s.dirty = true;
    }
  }
  startLoop();
}

/** Called by the IPC layer for every incoming frame. */
export function ingestFrame(frame: MeterFrame, stripIds: number[], busIds: string[]): void {
  let moved = false;
  frame.strips.forEach((values, i) => {
    const id = stripIds[i];
    if (id === undefined) return;
    if (applyTargets(getMeter(`s:${id}`), values)) moved = true;
  });
  frame.buses.forEach((values, i) => {
    const id = busIds[i];
    if (id === undefined) return;
    if (applyTargets(getMeter(`b:${id}` as MeterKey), values)) moved = true;
  });
  frame.stripsPre?.forEach((values, i) => {
    const id = stripIds[i];
    if (id === undefined) return;
    if (applyTargets(getMeter(`sp:${id}`), values)) moved = true;
  });
  frame.busesPre?.forEach((values, i) => {
    const id = busIds[i];
    if (id === undefined) return;
    if (applyTargets(getMeter(`bp:${id}` as MeterKey), values)) moved = true;
  });
  frame.stripBands?.forEach((values, i) => {
    const id = stripIds[i];
    if (id !== undefined) moved = applyBands(getMeter(`s:${id}`), values) || moved;
  });
  frame.busBands?.forEach((values, i) => {
    const id = busIds[i];
    if (id !== undefined) moved = applyBands(getMeter(`b:${id}` as MeterKey), values) || moved;
  });
  // Targets that did not move cannot make the display move, so a steady or
  // silent signal leaves a stopped loop stopped.
  if (moved) startLoop();
}

function applyBands(s: MeterState, v: number[]): boolean {
  const moved = v.some((db, i) => bandRow(db) !== bandRow(s.bandTargets[i] ?? SILENT));
  s.bandTargets = v;
  return moved;
}

/** Returns whether any target moved enough to be worth animating towards. */
function applyTargets(s: MeterState, v: number[]): boolean {
  const next: [number, number, number, number] = [
    v[0] ?? SILENT,
    v[1] ?? SILENT,
    v[2] ?? SILENT,
    v[3] ?? SILENT,
  ];
  const moved =
    Math.abs(next[0] - s.targetPeak[0]) >= EPSILON_DB ||
    Math.abs(next[1] - s.targetPeak[1]) >= EPSILON_DB ||
    Math.abs(next[2] - s.targetRms[0]) >= EPSILON_DB ||
    Math.abs(next[3] - s.targetRms[1]) >= EPSILON_DB;
  s.targetPeak[0] = next[0];
  s.targetPeak[1] = next[1];
  s.targetRms[0] = next[2];
  s.targetRms[1] = next[3];
  return moved;
}

/** Canvas components register their draw callback; one shared rAF loop runs them. */
export function registerRenderer(key: MeterKey, draw: () => void): () => void {
  const set = renderers.get(key) ?? new Set();
  renderers.set(key, set.add(draw));
  getMeter(key).dirty = true;
  startLoop();
  return () => {
    set.delete(draw);
    if (set.size === 0 && renderers.get(key) === set) renderers.delete(key);
  };
}

/** `document.hidden` alone misses a minimized window on Wayland, so the shell
 *  reports what it sees as well (visibility.rs). */
let windowVisible = true;
function asleep(): boolean {
  return !windowVisible || (typeof document !== "undefined" && document.hidden);
}

export function setWindowVisible(visible: boolean): void {
  windowVisible = visible;
  wake();
}

/** Back on screen: repaint unconditionally. WebKit may have dropped the canvas
 *  backing stores while the view was unmapped, and a silent or steady mixer
 *  would otherwise never move enough to redraw them. */
function wake(): void {
  if (asleep()) return;
  for (const s of states.values()) s.dirty = true;
  startLoop();
}

let running = false;
let lastTime = 0;

function startLoop(): void {
  if (running || renderers.size === 0) return;
  if (asleep()) return;
  running = true;
  lastTime = performance.now();
  requestAnimationFrame(tick);
}

/** Advance one meter's ballistics; returns whether anything visible moved. */
export function advance(s: MeterState, dt: number, now: number): boolean {
  let moved = false;
  for (let ch = 0; ch < 2; ch++) {
    const tp = s.targetPeak[ch]!;
    const tr = s.targetRms[ch]!;

    // Peak: instant attack, fast fall. The comparison is `>=`, not `>`: a
    // steady tone holds its target exactly, where `>` would decay one frame
    // and re-attack the next, flickering by 40 * dt forever and never letting
    // the loop settle.
    const peak = tp >= s.peak[ch]! ? tp : Math.max(SILENT, s.peak[ch]! - 40 * dt);
    if (Math.abs(peak - s.peak[ch]!) >= EPSILON_DB) moved = true;
    s.peak[ch] = peak;

    // RMS: smoothed both ways. The approach is asymptotic, so snap once the
    // remaining gap is sub-pixel rather than crawling towards it forever.
    if (Math.abs(tr - s.rms[ch]!) < EPSILON_DB) {
      s.rms[ch] = tr;
    } else {
      s.rms[ch]! += (tr - s.rms[ch]!) * Math.min(1, dt * 12);
      moved = true;
    }

    // Peak hold: 1.5 s, then 12 dB/s decay. `>=` for the same reason as
    // above — the hold line can never sit below the peak it is holding.
    if (s.peak[ch]! >= s.hold[ch]!) {
      if (s.peak[ch]! - s.hold[ch]! >= EPSILON_DB) moved = true;
      s.hold[ch] = s.peak[ch]!;
      s.holdAt[ch] = now;
    } else if (now - s.holdAt[ch]! > 1500) {
      const hold = Math.max(SILENT, s.hold[ch]! - 12 * dt);
      if (Math.abs(hold - s.hold[ch]!) >= EPSILON_DB) moved = true;
      s.hold[ch] = hold;
    }

    if (s.peak[ch]! >= -0.3 && !s.clip) {
      s.clip = true;
      moved = true;
    }
  }
  if (moved) s.dirty = true;
  return moved;
}

/** Advance needle and spectrum. Returns whether they are still on their way —
 *  not the same as visible: a band falls for several frames before it loses a
 *  row, and only that is worth a repaint. */
export function advanceDisplay(s: MeterState, dt: number, vu = vuOn): boolean {
  let busy = false;
  if (vu) {
    // A real VU meter takes ~300 ms to swing, both ways.
    const gap = vuDeflection((s.targetRms[0] + s.targetRms[1]) / 2) - s.vu;
    if (Math.abs(gap) >= 0.004) {
      s.vu += gap * Math.min(1, dt * 8);
      s.dirty = busy = true;
    }
  }
  s.bandTargets.forEach((target, i) => {
    const cur = s.bands[i] ?? SILENT;
    const next = target >= cur ? target : Math.max(target, cur - 45 * dt);
    if (next === cur) return;
    s.bands[i] = next;
    if (bandRow(next) !== bandRow(cur)) s.dirty = true;
    if (bandRow(next) !== bandRow(target)) busy = true;
  });
  return busy;
}

function tick(now: number): void {
  if (renderers.size === 0 || asleep()) {
    running = false;
    return;
  }
  // Cap the rate without consuming the elapsed time, so the next accepted
  // frame still advances the ballistics by the full interval.
  if (now - lastTime < MIN_FRAME_MS) {
    requestAnimationFrame(tick);
    return;
  }
  const dt = Math.min(0.1, (now - lastTime) / 1000);
  lastTime = now;

  let drew = false;
  for (const s of states.values()) {
    advance(s, dt, now);
    if (advanceDisplay(s, dt)) drew = true;
  }

  for (const [key, draws] of renderers) {
    const s = states.get(key);
    if (s?.dirty) {
      for (const draw of draws) draw();
      s.dirty = false;
      drew = true;
    }
  }

  for (const scene of scenes) {
    // A scene waiting for its turn must not be cut off by the loop parking.
    if (now - scene.last < scene.everyMs) {
      if (scene.busy) drew = true;
      continue;
    }
    scene.last = now;
    scene.busy = scene.draw(now);
    if (scene.busy) drew = true;
  }

  // Nothing moved and nothing was pending: park until a frame or an
  // interaction wakes us. This is the tray/idle case, and it is the norm.
  if (!drew) {
    running = false;
    return;
  }
  requestAnimationFrame(tick);
}

if (typeof document !== "undefined") {
  document.addEventListener("visibilitychange", wake);
}
