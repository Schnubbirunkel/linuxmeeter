<script lang="ts">
  import { mixer } from "../lib/state/mixer.svelte";
  import { ui } from "../lib/state/ui.svelte";
  import { saver } from "./saver.svelte";
  import { FROM_HOME_SCREEN } from "./address";

  let mics = $derived(mixer.strips.filter((s) => s.kind === "hardware"));
  let muted = $derived(mics.length > 0 && mics.every((s) => s.mute));

  /** Android; an iPhone gets rid of its address bar through the home screen. */
  const canFill = !!document.fullscreenEnabled && !FROM_HOME_SCREEN;
  let filled = $state(false);

  /** What UNDO took back; it may be out of sight. */
  let undone = $state<string | null>(null);
  let timer: ReturnType<typeof setTimeout> | undefined;
  function undo() {
    const label = mixer.undo();
    if (label === null) return;
    undone = label;
    clearTimeout(timer);
    timer = setTimeout(() => (undone = null), 2000);
  }
  function fill() {
    if (document.fullscreenElement) void document.exitFullscreen();
    else void document.documentElement.requestFullscreen({ navigationUI: "hide" }).catch(() => {});
  }
</script>

<svelte:document onfullscreenchange={() => (filled = !!document.fullscreenElement)} />

<header class="topbar">
  <select
    class="chip"
    aria-label="Profile"
    value={mixer.profileName}
    onchange={(e) => mixer.loadProfile(e.currentTarget.value)}
  >
    {#each mixer.profiles as p (p)}<option value={p}>{p}</option>{/each}
  </select>
  <button
    class="toggle mics"
    class:muted
    disabled={mics.length === 0}
    aria-pressed={muted}
    onclick={() => mixer.setMicsMute(!muted)}
  >
    {mics.length === 0 ? "NO MICS" : muted ? "MICS MUTED" : "MICS LIVE"}
  </button>
  <button class="toggle" disabled={!mixer.canUndo} aria-label="Undo the last change" onclick={undo}>UNDO</button>
  <button class="toggle" onclick={() => (ui.appsOpen = true)}>APPS</button>
  {#if canFill}
    <button class="toggle icon fill" aria-label={filled ? "Leave full screen" : "Full screen"} onclick={fill}>
      <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5">
        <path d={filled ? "M6 2v4H2M10 2v4h4M6 14v-4H2M10 14v-4h4" : "M2 6V2h4M14 6V2h-4M2 10v4h4M14 10v4h-4"} />
      </svg>
    </button>
  {/if}
  <button
    class="toggle icon moon"
    class:active={saver.settings.on}
    aria-label="Screen saver"
    aria-pressed={saver.settings.on}
    onclick={() => saver.toggle()}
  >
    <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4">
      <path d="M13.5 9.8A6 6 0 0 1 6.2 2.5a6 6 0 1 0 7.3 7.3z" stroke-linejoin="round" />
    </svg>
  </button>
  <button class="toggle icon" aria-label="Settings" onclick={() => (ui.settingsOpen = true)}>
    <svg width="18" height="18" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.25">
      <circle cx="8" cy="8" r="2.2" />
      <path d="M8 1.5v2M8 12.5v2M1.5 8h2M12.5 8h2M3.4 3.4l1.4 1.4M11.2 11.2l1.4 1.4M12.6 3.4l-1.4 1.4M4.8 11.2l-1.4 1.4" />
    </svg>
  </button>
</header>
{#if undone}<div class="undone" role="status">Undone: {undone}</div>{/if}

<style>
  .topbar {
    flex: none;
    display: flex;
    padding: 5px 3px;
    background: var(--bg-1);
    border-bottom: 1px solid var(--border-0);
  }
  .chip,
  .toggle {
    flex: none;
    height: 34px;
    margin: 0 3px;
    padding: 0 10px;
    font: 600 12px var(--ui);
    background: var(--bg-3);
    color: var(--text-1);
    border: 1px solid var(--border-0);
    border-radius: 4px;
  }
  .chip {
    flex: 1 1 90px;
    min-width: 0;
    max-width: 220px;
    font-size: 14px;
  }
  .mics {
    flex: 1 1 96px;
    white-space: nowrap;
  }
  .icon {
    width: 40px;
    padding: 0;
    display: flex;
    align-items: center;
    justify-content: center;
  }
  .toggle:disabled {
    opacity: 0.4;
  }
  /* An upright phone has no room for it, and little use. */
  @media (max-width: 430px) {
    .fill {
      display: none;
    }
    .chip,
    .toggle {
      margin: 0 2px;
      padding: 0 8px;
    }
    .icon {
      padding: 0;
    }
  }
  /* The narrowest phones find it in the settings. */
  @media (max-width: 350px) {
    .moon {
      display: none;
    }
  }
  .moon.active {
    color: var(--accent);
    border-color: var(--accent);
  }
  .undone {
    position: fixed;
    left: 50%;
    bottom: 18px;
    z-index: 60;
    max-width: 90%;
    padding: 9px 14px;
    transform: translateX(-50%);
    font-size: 13px;
    color: var(--text-1);
    background: var(--bg-3);
    border: 1px solid var(--accent);
    border-radius: 4px;
    pointer-events: none;
  }
  .topbar .mics.muted {
    background: var(--mute);
    border-color: var(--mute);
    color: var(--on-state, #fff);
  }
</style>
