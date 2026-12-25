<script lang="ts">
  import type { BusState } from "../lib/types";
  import { mixer } from "../lib/state/mixer.svelte";
  import { ui } from "../lib/state/ui.svelte";
  import StripHeader from "./StripHeader.svelte";
  import Meter from "./Meter.svelte";
  import StripDisplay from "./StripDisplay.svelte";
  import Scale from "./Scale.svelte";
  import Fader from "./Fader.svelte";
  import DbReadout from "./DbReadout.svelte";
  import Knob from "./Knob.svelte";
  import MuteSoloButtons from "./MuteSoloButtons.svelte";
  import GrMeter from "./GrMeter.svelte";
  import { limiterReduction } from "../lib/utils/dynamics";

  interface Props {
    /** Colour of this channel (degrees), for the themes that give each its own. */
    hue: number;
    bus: BusState;
  }
  let { hue, bus }: Props = $props();

  let isVirtual = $derived(bus.targetHwKey === null);
  let deviceOptions = $derived(
    isVirtual
      ? []
      : mixer.devices.filter((d) => d.mediaClass === "Audio/Sink").map((d) => ({ value: d.nodeName, label: d.description })),
  );
  let deviceDisplay = $derived(
    isVirtual
      ? "virtual source"
      : (mixer.devices.find((d) => d.nodeName === bus.targetHwKey)?.description ?? bus.targetHwKey ?? "—"),
  );
  // Channel row for the header: a dead stream (module failed to load) shows
  // "Error" (0); virtual (B) buses are stereo sources (2); A buses show the
  // target device's channel count (picker when more than two).
  let channelCount = $derived.by(() => {
    if (!bus.online) return 0;
    if (isVirtual || !bus.targetHwKey) return 2;
    return mixer.devices.find((d) => d.nodeName === bus.targetHwKey)?.channels ?? 0;
  });
</script>

<div class="strip" data-meter={`b:${bus.id}`} style:--hue={hue} class:offline={!bus.online}>
  <StripHeader
    label={bus.label}
    busBadge={bus.id}
    deviceValue={bus.targetHwKey}
    {deviceDisplay}
    {deviceOptions}
    deviceDisabled={isVirtual}
    ondevicechange={(v) => mixer.setBusTarget(bus.id, v, null)}
    {channelCount}
    showChannels={ui.channelSelectors}
    channels={bus.channels ?? null}
    onchannelchange={(v) => {
      if (bus.targetHwKey) mixer.setBusTarget(bus.id, bus.targetHwKey, v);
    }}
    onrename={(v) => mixer.rename({ bus: bus.id }, v)}
    nameTitle={`Shortcut id: ${bus.id}`}
    onremove={() => mixer.removeBus(bus.id)}
    removeTitle="Remove this bus"
  />

  <StripDisplay key={`b:${bus.id}`} />
  <div class="mf">
    <Meter key={`b:${bus.id}`} {hue} />
    <Scale />
    <Fader
      value={bus.gainDb}
      onchange={(db) => mixer.setGain({ bus: bus.id }, db)}
      onstart={() => mixer.beginGainDrag({ bus: bus.id })}
      onend={() => mixer.endGainDrag({ bus: bus.id })}
    />
  </div>
  <DbReadout value={bus.gainDb} />

  <div class="sep"></div>
  <div class="knobs">
    <Knob
      label="LIM"
      min={-12}
      max={0}
      value={bus.limiter.thresholdDb}
      defaultValue={-1}
      enabled={bus.limiter.enabled}
      onchange={(v) => mixer.setLimiterParams(bus.id, { ...bus.limiter, thresholdDb: v })}
      onenabledchange={(on) => mixer.setLimiterParams(bus.id, { ...bus.limiter, enabled: on })}
    />
    <div class="btncol">
      <button
        class="limbtn"
        class:active={bus.limiter.enabled}
        aria-pressed={bus.limiter.enabled}
        title={bus.limiter.enabled ? "Limiter on — click to switch it off completely" : "Limiter off — click to switch it on"}
        onclick={() => mixer.setLimiterParams(bus.id, { ...bus.limiter, enabled: !bus.limiter.enabled })}
      >
        {bus.limiter.enabled ? "ON" : "OFF"}
      </button>
      {#if !isVirtual}
        <button
          class="limbtn"
          class:active={bus.eq.enabled}
          aria-pressed={bus.eq.enabled}
          title="Output EQ: corrects how these speakers / headphones sound to you. Not heard on the virtual microphones (B buses)."
          onclick={() => (ui.eqBus = bus.id)}
        >
          EQ
        </button>
      {/if}
    </div>
  </div>
  <GrMeter
    key={`bp:${bus.id}`}
    width={110}
    deps={[bus.gainDb, bus.limiter.thresholdDb, bus.limiter.enabled, bus.mute]}
    reduction={(pre) => (bus.mute ? 0 : limiterReduction(pre, bus.gainDb, bus.limiter.thresholdDb, bus.limiter.enabled))}
  />

  <MuteSoloButtons mute={bus.mute} onmute={(on) => mixer.setMute({ bus: bus.id }, on)} />
</div>

<style>
  .strip {
    width: var(--bus-w);
    flex: none;
    background: var(--bg-2);
    border: 1px solid var(--border-0);
    border-radius: 4px;
    box-shadow: inset 0 1px 0 var(--hl-top);
    padding: 8px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .strip.offline {
    opacity: 0.45;
  }
  .sep {
    height: 1px;
    background: var(--border-0);
    margin: 0 -8px;
  }
  .mf {
    display: flex;
    justify-content: center;
    gap: 5px;
    padding-top: 8px;
    /* Extra strip height becomes fader/meter travel, not blank card. */
    flex: 1;
    min-height: calc(var(--fader-h) + 8px);
  }
  .knobs {
    display: flex;
    justify-content: center;
    gap: 8px;
  }
  .knobs {
    align-items: center;
  }
  .btncol {
    display: flex;
    flex-direction: column;
    gap: 3px;
  }
  .limbtn {
    width: 30px;
    height: 20px;
    font: 500 9px var(--mono);
    letter-spacing: 0.06em;
    background: var(--bg-3);
    color: var(--text-3);
    border: 1px solid var(--border-0);
    border-radius: 2px;
    box-shadow: inset 0 1px 0 var(--hl-top);
  }
  .limbtn:hover {
    background: var(--bg-4);
    color: var(--text-2);
  }
  .limbtn.active {
    background: var(--accent-glow);
    color: var(--accent);
    border-color: var(--accent);
  }
</style>
