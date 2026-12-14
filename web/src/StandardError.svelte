<script lang="ts">
  import { lineCount } from './output';

  let { text, info }: { text: string; info: string } = $props();
  const id = $props.id();
  let expanded = $state(false);
  const lines = $derived(lineCount(text));
</script>

<div class:expanded>
  <button type="button" aria-expanded={expanded} aria-controls={id} onclick={() => expanded = !expanded}>
    <svg viewBox="0 0 16 16" aria-hidden="true"><path d="m5 3 5 5-5 5" /></svg>
    Standard error
    <span class="count" class:attention={lines > 0}>
      {lines ? `${lines} ${lines === 1 ? 'line' : 'lines'}` : 'Empty'}
    </span>
    {#if info}<span class="muted">{info}</span>{/if}
  </button>
  <!-- Keyboard users need to scroll retained output. -->
  <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
  <pre {id} hidden={!expanded} role="region" aria-label="Standard error" tabindex="0">{text}</pre>
</div>

<style>
  div {
    display: flex; flex-direction: column; flex: none;
    border-top: 1px solid var(--frame);
  }
  .expanded { flex-basis: 32%; }
  button {
    display: flex; align-items: center; flex-wrap: wrap; gap: .625rem;
    background: var(--subtle); border: none; padding: .625rem .875rem; text-align: start;
  }
  svg { width: 1em; height: 1em; fill: none; stroke: currentColor; stroke-width: 2; }
  .expanded svg { transform: rotate(90deg); }
  .count { padding: .125rem .5rem; font-size: .8125rem; background: var(--surface); color: var(--muted); }
  .attention { background: var(--attention-surface); color: var(--attention-ink); border-left: 3px solid currentColor; }
  .muted { font-size: .875rem; font-weight: 400; }
  pre {
    contain: size; flex: 1; min-height: 3rem; background: var(--surface); border: none;
    padding: .625rem 1rem; font-size: .875rem; line-height: 1.65;
  }
  button:focus-visible, pre:focus-visible { outline-offset: -3px; }
  @media (max-width: 50rem) {
    button { padding: .5rem; gap: .375rem; font-size: .875rem; }
    pre { font-size: .75rem; }
  }
</style>
