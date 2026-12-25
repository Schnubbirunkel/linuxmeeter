<script lang="ts">
  import { ui } from "../lib/state/ui.svelte";
  import { THEMES } from "../lib/themes";
</script>

<div class="label" id="theme-label">Theme</div>
<div class="themes" role="radiogroup" aria-labelledby="theme-label">
  {#each THEMES as t (t.id)}
    <button
      class="theme"
      class:active={ui.theme === t.id}
      role="radio"
      aria-checked={ui.theme === t.id}
      title={t.hint}
      onclick={() => ui.pickTheme(t.id)}
    >
      <span class="preview" style:background={t.preview.bg}>
        {#each t.preview.bars as color, i}
          <span class="mini" style:background={t.preview.panel}>
            <span style:background={color} style:height="{[62, 80, 45][i]}%"></span>
          </span>
        {/each}
      </span>
      {t.name}
    </button>
  {/each}
</div>
<div class="hint">
  {THEMES.find((t) => t.id === ui.theme)?.hint} Animations stop in silence and while the window is hidden.
</div>

<style>
  .label {
    font-size: 12px;
    font-weight: 600;
    color: var(--text-1);
  }
  .hint {
    margin-top: -4px;
    font-size: 11px;
    line-height: 1.45;
    color: var(--text-2);
  }
  .themes {
    display: grid;
    grid-template-columns: repeat(5, minmax(0, 1fr));
    gap: 6px;
  }
  .theme {
    display: flex;
    flex-direction: column;
    gap: 5px;
    padding: 4px;
    font-size: 11px;
    line-height: 1.25;
    color: var(--text-2);
    background: var(--bg-3);
    border: 1px solid var(--border-0);
    border-radius: 4px;
  }
  .theme:hover {
    background: var(--bg-4);
    color: var(--text-1);
  }
  .theme.active {
    border-color: var(--accent);
    color: var(--accent);
  }
  .preview {
    width: 100%;
    height: 44px;
    padding: 5px;
    display: flex;
    gap: 4px;
    border-radius: 2px;
  }
  .mini {
    flex: 1;
    padding: 3px;
    display: flex;
    align-items: flex-end;
    justify-content: center;
    border-radius: 1px;
  }
  .mini span {
    width: 5px;
  }
</style>
