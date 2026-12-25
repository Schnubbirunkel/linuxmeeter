<script lang="ts">
  /** "linuxmeeter <version> is available" — found by the background check. */
  import { ipc } from "../lib/ipc";
  import { update } from "../lib/state/update.svelte";
</script>

{#if update.offer}
  {@const offer = update.offer}
  <div class="banner" role="status">
    <svg width="14" height="14" viewBox="0 0 16 16" fill="none" aria-hidden="true">
      <path d="M8 2v7.5M4.8 6.5L8 9.7l3.2-3.2M2.5 13.5h11" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" />
    </svg>
    <div class="text">
      {#if update.installing}
        <b>linuxmeeter {offer.latest}</b>: {update.progress}
      {:else}
        <b>linuxmeeter {offer.latest}</b> is available. You have {offer.currentVersion}.
        {#if update.error}<span class="err">{update.error}</span>{/if}
      {/if}
    </div>
    {#if !update.installing}
      <button class="btn primary" title="Download, install and restart linuxmeeter" onclick={() => update.install(offer)}>UPDATE</button>
      <button class="btn" title="What is new" onclick={() => ipc.openReleasePage(offer.releaseUrl)}>NOTES</button>
      <button class="btn" title="Hide until the next start or a newer version" onclick={() => update.dismiss()}>LATER</button>
    {/if}
  </div>
{/if}

<style>
  .banner {
    flex: none;
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 6px 12px;
    background: var(--accent-glow);
    border-bottom: 1px solid var(--accent);
    color: var(--accent);
  }
  .text {
    flex: 1;
    min-width: 0;
    font-size: 11px;
    line-height: 1.4;
    color: var(--text-1);
  }
  .text b {
    color: var(--accent);
  }
  .err {
    margin-left: 6px;
    color: var(--mute);
  }
  .btn {
    flex: none;
    height: 22px;
    padding: 0 8px;
    font: 500 10px var(--mono);
    letter-spacing: 0.06em;
    background: var(--bg-3);
    color: var(--text-2);
    border: 1px solid var(--border-0);
    border-radius: 2px;
  }
  .btn:hover {
    background: var(--bg-4);
    color: var(--text-1);
  }
  .btn.primary {
    background: var(--accent);
    color: var(--on-accent);
    border-color: var(--accent);
  }
  .btn.primary:hover {
    background: var(--accent-hi);
  }
</style>
