<script lang="ts">
  import { windowState } from "../lib/state/window.svelte";
  import { close, minimize, toggleMaximize } from "../lib/window";
</script>

<div class="controls">
  <button class="winbtn" title="Minimize" onclick={() => minimize()}>
    <svg width="12" height="12" viewBox="0 0 12 12"><path d="M2 6h8" stroke="currentColor" stroke-width="1.25" /></svg>
  </button>
  <button class="winbtn" title={windowState.maximized ? "Restore" : "Maximize"} onclick={() => toggleMaximize()}>
    <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" stroke-width="1.25">
      {#if windowState.maximized}
        <path d="M2 4.5h5.5v5.5h-5.5zM4.5 4.5v-2.5h5.5v5.5h-2.5" />
      {:else}
        <rect x="2.5" y="2.5" width="7" height="7" />
      {/if}
    </svg>
  </button>
  <button class="winbtn close" title="Close (stays in tray)" onclick={() => close()}>
    <svg width="12" height="12" viewBox="0 0 12 12"><path d="M2.5 2.5l7 7M9.5 2.5l-7 7" stroke="currentColor" stroke-width="1.25" /></svg>
  </button>
</div>

<style>
  .controls {
    display: flex;
    align-items: center;
    height: 100%;
  }
  .winbtn {
    width: 46px;
    height: var(--topbar-h);
    display: flex;
    align-items: center;
    justify-content: center;
    color: var(--text-2);
  }
  .winbtn:hover {
    background: var(--bg-4);
    color: var(--text-1);
  }
  .winbtn.close:hover {
    background: var(--mute);
    color: var(--on-state, #fff);
  }
</style>
