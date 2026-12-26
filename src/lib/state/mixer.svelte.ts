/** Reactive control state + optimistic mutations.
 *
 * User interaction writes local state immediately, then forwards to the
 * backend. Continuous controls (fader drags) throttle IPC to one call per
 * animation frame, with a guaranteed final send.
 */
import { CH_NULL, type AppState, type BusId, type BusState, type ChannelPair, type StripKind, type CompParams, type DeviceInfo, type EqParams, type GateParams, type LimiterParams, type StripState } from "../types";
import { ipc, type Target } from "../ipc";
import { ingestFrame, setWindowVisible } from "./meters";

class MixerStore {
  strips = $state<StripState[]>([]);
  buses = $state<BusState[]>([]);
  devices = $state<DeviceInfo[]>([]);
  profileName = $state("Default");
  profiles = $state<string[]>([]);
  takeDefaultOutput = $state(false);
  volumeDevice = $state<string | null>(null);
  ready = $state(false);
  error = $state<string | null>(null);

  anySolo = $derived(this.strips.some((s) => s.solo));

  /** Per-target pending gain send (rAF-throttled). */
  #pendingGain = new Map<string, { target: Target; db: number }>();
  #flushScheduled = false;
  /** Targets with an active drag: incoming backend echoes are ignored for these. */
  #dragging = new Set<string>();

  async init(): Promise<void> {
    ipc.onMeters((frame) =>
      ingestFrame(
        frame,
        this.strips.map((x) => x.id),
        this.buses.map((x) => x.id),
      ),
    );
    ipc.onWindowVisible(setWindowVisible);
    // The engine builds its PipeWire graph asynchronously at startup, which
    // can take a while (no sound card yet): the first state then arrives as
    // an event, so listen before asking.
    ipc.onStateChanged((state) => this.#apply(state, true));
    while (!this.ready) {
      try {
        this.#apply(await ipc.getState());
      } catch {
        await new Promise((r) => setTimeout(r, 1000));
      }
    }
  }

  #apply(s: AppState, guardDragging = false): void {
    if (guardDragging && this.#dragging.size > 0) {
      // Keep locally-dragged gains; take everything else.
      const held = new Map<string, number>();
      for (const key of this.#dragging) {
        const t = keyToTarget(key);
        const cur = this.#find(t);
        if (cur) held.set(key, cur.gainDb);
      }
      this.strips = s.strips;
      this.buses = s.buses;
      for (const [key, db] of held) {
        const o = this.#find(keyToTarget(key));
        if (o) o.gainDb = db;
      }
    } else {
      this.strips = s.strips;
      this.buses = s.buses;
    }
    // Rust sends CH_NULL (u32::MAX) for an unlinked side; TS uses null.
    for (const t of [...this.strips, ...this.buses]) {
      if (t.channels && t.channels !== null) {
        t.channels = [t.channels[0] === CH_NULL ? null : t.channels[0], t.channels[1] === CH_NULL ? null : t.channels[1]];
      }
    }
    this.devices = s.devices;
    this.profileName = s.profileName;
    this.profiles = s.profiles ?? [s.profileName];
    this.takeDefaultOutput = s.takeDefaultOutput;
    this.volumeDevice = s.volumeDevice ?? null;
    this.ready = true;
    this.error = null;
  }

  setVolumeDevice(node: string | null): void {
    this.volumeDevice = node;
    void ipc.setVolumeDevice(node);
  }

  #find(t: Target): StripState | BusState | undefined {
    return "strip" in t ? this.strips.find((s) => s.id === t.strip) : this.buses.find((b) => b.id === t.bus);
  }

  strip(id: number): StripState | undefined {
    return this.strips.find((s) => s.id === id);
  }

  bus(id: BusId): BusState | undefined {
    return this.buses.find((b) => b.id === id);
  }

  beginGainDrag(target: Target): void {
    this.#dragging.add(targetKey(target));
  }

  endGainDrag(target: Target): void {
    this.#dragging.delete(targetKey(target));
    this.#flushGains();
  }

  setGain(target: Target, db: number): void {
    const o = this.#find(target);
    if (o) o.gainDb = db;
    this.#pendingGain.set(targetKey(target), { target, db });
    if (!this.#flushScheduled) {
      this.#flushScheduled = true;
      requestAnimationFrame(() => this.#flushGains());
    }
  }

  #flushGains(): void {
    this.#flushScheduled = false;
    for (const { target, db } of this.#pendingGain.values()) void ipc.setGain(target, db);
    this.#pendingGain.clear();
  }

  setMute(target: Target, mute: boolean): void {
    const o = this.#find(target);
    if (o) o.mute = mute;
    void ipc.setMute(target, mute);
  }

  setSolo(stripId: number, solo: boolean): void {
    const s = this.strip(stripId);
    if (s) s.solo = solo;
    void ipc.setSolo(stripId, solo);
  }

  setRoute(stripId: number, bus: BusId, on: boolean): void {
    const s = this.strip(stripId);
    if (s) s.routes[bus] = on;
    void ipc.setRoute(stripId, bus, on);
  }

  setGateParams(stripId: number, params: GateParams): void {
    const s = this.strip(stripId);
    if (s) s.gate = params;
    void ipc.setGateParams(stripId, params);
  }

  setCompParams(stripId: number, params: CompParams): void {
    const s = this.strip(stripId);
    if (s) s.comp = params;
    void ipc.setCompParams(stripId, params);
  }

  setEqParams(stripId: number, params: EqParams): void {
    const s = this.strip(stripId);
    if (s) s.eq = params;
    void ipc.setEqParams(stripId, params);
  }

  setBusEqParams(bus: BusId, params: EqParams): void {
    const b = this.bus(bus);
    if (b) b.eq = params;
    void ipc.setBusEqParams(bus, params);
  }

  setLimiterParams(bus: BusId, params: LimiterParams): void {
    const b = this.bus(bus);
    if (b) b.limiter = params;
    void ipc.setLimiterParams(bus, params);
  }

  setStripDevice(stripId: number, hwKey: string, channels?: ChannelPair): void {
    const s = this.strip(stripId);
    if (s) {
      s.hwKey = hwKey;
      if (channels !== undefined) s.channels = channels;
    }
    void ipc.setStripDevice(stripId, hwKey, channels);
  }

  setBusTarget(bus: BusId, hwKey: string, channels?: ChannelPair): void {
    const b = this.bus(bus);
    if (b) {
      b.targetHwKey = hwKey;
      if (channels !== undefined) b.channels = channels;
    }
    void ipc.setBusTarget(bus, hwKey, channels);
  }

  rename(target: Target, label: string): void {
    const clean = label.trim();
    const o = this.#find(target);
    if (!o || !clean || clean === o.label) return;
    o.label = clean;
    void ipc.rename(target, clean);
  }

  loadProfile(name: string): void {
    if (name === this.profileName) return;
    void ipc.loadProfile(name);
  }

  saveProfileAs(name: string): void {
    const clean = name.trim();
    if (!clean || clean === this.profileName) return;
    void ipc.saveProfileAs(clean);
  }

  deleteProfile(name: string): void {
    if (name === this.profileName) return;
    this.profiles = this.profiles.filter((p) => p !== name);
    void ipc.deleteProfile(name);
  }

  addStrip(kind: StripKind): void {
    void ipc.addStrip(kind);
  }

  removeStrip(stripId: number): void {
    this.strips = this.strips.filter((s) => s.id !== stripId);
    void ipc.removeStrip(stripId);
  }

  addBus(hardware: boolean): void {
    void ipc.addBus(hardware);
  }

  removeBus(bus: BusId): void {
    this.buses = this.buses.filter((b) => b.id !== bus);
    void ipc.removeBus(bus);
  }

  setDefaultOutput(on: boolean): void {
    this.takeDefaultOutput = on;
    void ipc.setDefaultOutput(on);
  }
}

function targetKey(t: Target): string {
  return "strip" in t ? `s:${t.strip}` : `b:${t.bus}`;
}

function keyToTarget(key: string): Target {
  const [kind, id] = key.split(":");
  return kind === "s" ? { strip: Number(id) } : { bus: id as BusId };
}

export const mixer = new MixerStore();
