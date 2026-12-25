/** Mirrors crates/lm-protocol (serde-renamed to camelCase at the IPC boundary). */

export type BusId = "A1" | "A2" | "A3" | "A4" | "B1" | "B2" | "B3";
/** Every bus a mixer can have, in display order; a profile uses a subset (AppState.buses). */
export const BUS_IDS: BusId[] = ["A1", "A2", "A3", "A4", "B1", "B2", "B3"];
export const isHardwareBus = (id: BusId): boolean => id.startsWith("A");

export type StripKind = "virtual" | "hardware";

export interface GateParams {
  enabled: boolean;
  thresholdDb: number;
  attackMs: number;
  releaseMs: number;
  holdMs: number;
}

export interface CompParams {
  enabled: boolean;
  thresholdDb: number;
  ratio: number;
  attackMs: number;
  releaseMs: number;
  makeupDb: number;
}

export interface LimiterParams {
  enabled: boolean;
  thresholdDb: number;
  releaseMs: number;
}

export type EqBandKind = "low_shelf" | "peak" | "high_shelf" | "low_cut" | "high_cut";
/** Panel bands the 16-band plugin leaves room for (lm_protocol::MAX_EQ_BANDS). */
export const MAX_EQ_BANDS = 12;

export interface EqBand {
  kind: EqBandKind;
  freqHz: number;
  gainDb: number;
  q: number;
}

export interface EqParams {
  enabled: boolean;
  /** The EQ panel's bands, 0..MAX_EQ_BANDS. */
  bands: EqBand[];
  /** The voice-color pad's four bands. */
  color: EqBand[];
}

/** Wire value for "no channel / unlinked side" (the UI's `[-]`); matches
 * `lm_protocol::CH_NULL` (u32::MAX) on the Rust side. */
export const CH_NULL = 4294967295;

/** A channel pair as 0-based indices; a `null` side is unlinked, `null`
 * pair = default first pair. */
export type ChannelPair = [number | null, number | null] | null;

export interface StripState {
  id: number;
  kind: StripKind;
  label: string;
  /** Stable PipeWire identity (node.name) for hardware strips. */
  hwKey: string | null;
  /** Which two channels of the hardware device this strip captures, 0-based (null = channels 1–2). */
  channels?: ChannelPair;
  online: boolean;
  gainDb: number;
  mute: boolean;
  solo: boolean;
  routes: Record<BusId, boolean>;
  gate: GateParams;
  comp: CompParams;
  eq: EqParams;
}

export interface BusState {
  id: BusId;
  label: string;
  targetHwKey: string | null;
  /** Which two channels of the target device this bus plays to, 0-based (null = channels 1–2). */
  channels?: ChannelPair;
  online: boolean;
  gainDb: number;
  mute: boolean;
  limiter: LimiterParams;
  /** Output EQ — A buses only (speaker / headphone correction). */
  eq: EqParams;
}

export interface DeviceInfo {
  nodeName: string;
  description: string;
  mediaClass: string;
  serial: number;
  channels: number;
  /** PipeWire global id. */
  id?: number;
}

export interface AppState {
  strips: StripState[];
  buses: BusState[];
  devices: DeviceInfo[];
  profileName: string;
  /** Every saved profile name, sorted; includes profileName. */
  profiles: string[];
  /** True while linuxmeeter's System strip is the system default output. */
  takeDefaultOutput: boolean;
  /** The active profile's main output: what the volume keys control (null = the desktop's default). */
  volumeDevice?: string | null;
}

/** One batched meter update, ~30/s. Channel layout: [peakL, peakR, rmsL, rmsR] in dBFS. */
export interface MeterFrame {
  seq: number;
  /** Keyed by strip id order in AppState.strips. */
  strips: number[][];
  /** Keyed by bus order in AppState.buses. */
  buses: number[][];
  /** Each strip's input before gain and dynamics. */
  stripsPre?: number[][];
  /** Each bus's mix before gain and limiter. */
  busesPre?: number[][];
  /** RMS per spectrum band (dBFS), only while the theme with a spectrum is on. */
  stripBands?: number[][];
  busBands?: number[][];
}

/** s/b: strip/bus output; sp/bp: before the strip's dynamics / the bus limiter. */
export type MeterKey = `s:${number}` | `b:${BusId}` | `sp:${number}` | `bp:${BusId}`;
