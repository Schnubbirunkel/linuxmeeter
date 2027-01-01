<script lang="ts">
  import DeviceSelect from "./DeviceSelect.svelte";

  interface Option {
    value: string;
    label: string;
  }
  interface Props {
    label: string;
    busBadge?: string;
    deviceValue: string | null;
    deviceDisplay: string;
    deviceOptions: Option[];
    ondevicechange?: (value: string) => void;
    deviceDisabled?: boolean;
    /** Channel picker for the selected device: total channel count. `L:`/`R:`
     * buttons when more than two, a "Mono"/"Stereo" badge at one/two (virtual
     * strips/buses are stereo streams and report 2), "Error" when the stream
     * is not functional (0). */
    channelCount?: number;
    /** Selected device channels, 0-based; a `null` side is unlinked (`-`),
     * `null` pair = default first pair. */
    channels?: [number | null, number | null] | null;
    onchannelchange?: (channels: [number | null, number | null] | null) => void;
    /** Master switch (Settings) for the channel row and badges. */
    showChannels?: boolean;
    /** Double-click the name to rename; omitted = not renamable. */
    onrename?: (label: string) => void;
    /** Extra tooltip line for the name (e.g. the id for shortcuts). */
    nameTitle?: string;
    /** Shows an × that removes the strip (second click confirms). */
    onremove?: () => void;
    removeTitle?: string;
  }
  let {
    label,
    busBadge,
    deviceValue,
    deviceDisplay,
    deviceOptions,
    ondevicechange,
    deviceDisabled,
    channelCount,
    channels,
    onchannelchange,
    showChannels = true,
    onrename,
    nameTitle,
    onremove,
    removeTitle = "Remove",
  }: Props = $props();

  let armed = $state(false);
  let disarm: ReturnType<typeof setTimeout> | undefined;
  function remove() {
    if (armed) {
      clearTimeout(disarm);
      armed = false;
      onremove?.();
      return;
    }
    armed = true;
    disarm = setTimeout(() => (armed = false), 2500);
  }

  let editing = $state(false);
  let draft = $state("");

  function startEdit() {
    if (!onrename) return;
    draft = label;
    editing = true;
  }
  function commit() {
    if (!editing) return;
    editing = false;
    const v = draft.trim();
    if (v && v !== label) onrename?.(v);
  }
  function onkeydown(e: KeyboardEvent) {
    if (e.key === "Enter") commit();
    else if (e.key === "Escape") {
      e.stopPropagation();
      editing = false;
    }
  }
  function focusSelect(el: HTMLInputElement) {
    el.focus();
    el.select();
  }

  let chL = $derived(channels?.[0] ?? null);
  let chR = $derived(channels?.[1] ?? null);
  // 1-based display, left-padded to width two so the button width is stable.
  const chLabel = (v: number | null) => (v === null ? "-" : String(v + 1)).padStart(2, " ");
  // Clicking a side always cycles it through -, 1 … N, back to -. A side may
  // stay null while the other is set ([1] [-]); both null = default pair.
  // The same channel on both sides is a mono choice.
  function bump(side: 0 | 1) {
    if (!onchannelchange || !channelCount) return;
    const v = side === 0 ? chL : chR;
    const next = v === null ? 0 : v + 1 >= channelCount ? null : v + 1;
    const a = side === 0 ? next : chL;
    const b = side === 1 ? next : chR;
    onchannelchange(a === null && b === null ? null : [a, b]);
  }
</script>

<div class="head">
  <div class="nrow">
    {#if busBadge}<span class="busid">{busBadge}</span>{/if}
    {#if editing}
      <input
        class="name edit"
        maxlength="32"
        bind:value={draft}
        onblur={commit}
        {onkeydown}
        use:focusSelect
        aria-label="Name"
        data-no-drag
      />
    {:else}
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div
        class="name"
        class:renamable={!!onrename}
        title={onrename ? `Double-click to rename${nameTitle ? `\n${nameTitle}` : ""}` : nameTitle}
        ondblclick={startEdit}
      >
        {label}
      </div>
    {/if}
    {#if onremove && !editing}
      <button class="rm" class:armed title={armed ? "Click again to remove" : removeTitle} onclick={remove}>
        {#if armed}remove?{:else}<svg width="8" height="8" viewBox="0 0 12 12"><path d="M2.5 2.5l7 7M9.5 2.5l-7 7" stroke="currentColor" stroke-width="1.6" /></svg>{/if}
      </button>
    {/if}
  </div>
  <div class="devrow">
    <DeviceSelect
      value={deviceValue}
      display={deviceDisplay}
      options={deviceOptions}
      onchange={ondevicechange}
      disabled={deviceDisabled}
    />
    {#if showChannels}
      {#if channelCount === 1}
        <div class="chrow"><span class="chbadge">Mono</span></div>
      {:else if channelCount === 2}
        <div class="chrow"><span class="chbadge">Stereo</span></div>
      {:else if channelCount && channelCount > 2}
        <div class="chrow">
          <button class="ch" title="Left channel — click to cycle" onclick={() => bump(0)}>L: {chLabel(chL)}</button>
          <button class="ch" title="Right channel — click to cycle" onclick={() => bump(1)}>R: {chLabel(chR)}</button>
        </div>
      {:else}
        <div class="chrow"><span class="chbadge" title="This audio stream failed to initialize (e.g. missing DSP dependencies)">Error</span></div>
      {/if}
    {/if}
  </div>
</div>

<style>
  .devrow {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .chrow {
    display: flex;
    gap: 2px;
  }
  .chbadge {
    margin: 0 auto;
    height: 22px;
    display: inline-flex;
    align-items: center;
    padding: 0 6px;
    background: var(--bg-3);
    border: 1px solid var(--border-0);
    border-radius: 2px;
    font: 500 11px var(--mono);
    color: var(--text-3);
  }
  .ch {
    flex: 1;
    min-width: 0;
    height: 22px;
    padding: 0 6px;
    background: var(--bg-3);
    border: 1px solid var(--border-0);
    border-radius: 2px;
    box-shadow: inset 0 1px 0 var(--hl-top);
    font: 500 11px var(--mono);
    color: var(--text-2);
    text-align: left;
    white-space: pre;
  }
  .ch:hover {
    background: var(--bg-4);
    color: var(--text-1);
  }
  .head {
    display: flex;
    flex-direction: column;
    gap: 5px;
  }
  .nrow {
    display: flex;
    align-items: baseline;
    gap: 6px;
    min-width: 0;
  }
  .busid {
    font: 600 10px var(--mono);
    letter-spacing: 0.08em;
    color: var(--accent);
  }
  .name {
    font-size: 12px;
    font-weight: 600;
    color: var(--text-1);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .nrow .name {
    flex: 1;
    min-width: 0;
  }
  .rm {
    flex: none;
    align-self: center;
    height: 14px;
    min-width: 14px;
    padding: 0 2px;
    display: flex;
    align-items: center;
    justify-content: center;
    color: var(--text-3);
    border-radius: 2px;
    opacity: 0;
    font: 500 9px var(--mono);
  }
  .head:hover .rm,
  .rm.armed {
    opacity: 1;
  }
  .rm:hover {
    color: var(--text-1);
  }
  .rm.armed {
    background: var(--mute);
    color: var(--on-state, #fff);
  }
  .name.renamable {
    cursor: text;
  }
  .name.edit {
    flex: 1;
    min-width: 0;
    height: 18px;
    padding: 0 4px;
    margin: -2px 0 -2px -4px;
    background: var(--bg-0);
    border: 1px solid var(--accent);
    border-radius: 2px;
    outline: none;
    font: inherit;
    font-size: 12px;
    font-weight: 600;
    color: var(--text-1);
  }
</style>
