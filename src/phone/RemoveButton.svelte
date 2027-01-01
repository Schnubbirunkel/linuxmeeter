<script lang="ts">
  /** Asks once more before it removes something. */
  let { label, onremove }: { label: string; onremove: () => void } = $props();
  let armed = $state(false);
  let timer: ReturnType<typeof setTimeout> | undefined;
  function tap() {
    clearTimeout(timer);
    if (armed) onremove();
    armed = !armed;
    if (armed) timer = setTimeout(() => (armed = false), 3000);
  }
</script>

<button class="btn" class:armed onclick={tap}>{armed ? "Tap again to remove" : label}</button>

<style>
  .btn.armed {
    background: var(--mute);
    border-color: var(--mute);
    color: var(--on-state, #fff);
  }
</style>
