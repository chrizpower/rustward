<script lang="ts">
  import type { OutputBuffer } from './output.svelte';
  import OutputActions from './OutputActions.svelte';
  import OutputView from './OutputView.svelte';

  let { output, number, failed }: { failed: boolean; output: OutputBuffer; number?: string } = $props();
  const id = $props.id();
  let manual = $state<boolean>();
  const expanded = $derived(manual ?? (failed && output.offset > 0));
  const lines = $derived(output.lines);
</script>

<div class={['drawer', { expanded }]}>
  <div class="toolbar">
    <button type="button" aria-expanded={expanded} aria-controls={id} onclick={() => manual = !expanded}>
      <svg viewBox="0 0 16 16" aria-hidden="true"><path d="m5 3 5 5-5 5" /></svg>
      Standard error
      <span class={['count', { attention: lines > 0 }]}>
        {lines ? `${lines} ${lines === 1 ? 'line' : 'lines'}` : 'Empty'}
      </span>
      {#if output.info}<span class="muted">{output.info}</span>{/if}
    </button>
    <OutputActions {output} {number} stream="stderr" />
  </div>
  <div {id} class="body" hidden={!expanded}>
    {#if expanded}<OutputView {output} label="Standard error" />{/if}
  </div>
</div>

<style>
  div.drawer {
    display: flex; flex-direction: column; flex: none;
    border-top: 1px solid var(--frame);
  }
  .toolbar { display: flex; align-items: center; background: var(--subtle); padding-inline-end: .875rem; }
  .body:not([hidden]) { display: flex; flex-direction: column; flex: 1; min-height: 0; }
  .drawer.expanded { flex-basis: 32%; }
  button {
    flex: 1; display: flex; align-items: center; flex-wrap: wrap; gap: .625rem;
    background: var(--subtle); border: none; padding: .625rem .875rem; text-align: start;
  }
  svg { width: 1em; height: 1em; fill: none; stroke: currentColor; stroke-width: 2; }
  .expanded svg { transform: rotate(90deg); }
  .count { padding: .125rem .5rem; font-size: .8125rem; background: var(--surface); color: var(--muted); }
  .attention { background: var(--attention-surface); color: var(--attention-ink); border-left: 3px solid currentColor; }
  .muted { font-size: .875rem; font-weight: 400; }
  button:focus-visible { outline-offset: -3px; }
  @media (max-width: 50rem) {
    button { padding: .5rem; gap: .375rem; font-size: .875rem; }
    .toolbar { padding-inline-end: .5rem; }
  }
</style>
