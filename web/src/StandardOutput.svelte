<script lang="ts">
  import { tick } from 'svelte';
  import { pattern, type OutputBuffer } from './output.svelte';
  import DownloadOutput from './DownloadOutput.svelte';
  import OutputView from './OutputView.svelte';

  let { output, number }: { output: OutputBuffer; number?: string } = $props();
  let view: OutputView;
  let paused = $state<number>();
  let query = $state('');
  let selected = $state(0);
  const unread = $derived(paused === undefined ? 0 : output.lines - paused);

  const matches = $derived.by(() => {
    let count = 0;
    let page = -1;
    let index = -1;
    if (query) {
      const regex = pattern(query);
      for (const [i, text] of output.pages.entries()) {
        let local = 0;
        regex.lastIndex = 0;
        while (regex.test(text)) {
          if (count === selected) {
            page = i;
            index = local;
          }
          count++;
          local++;
        }
      }
    }
    return { count, page, index };
  });

  async function find(step: number) {
    selected = step && matches.count ? (selected + step + matches.count) % matches.count : 0;
    await tick();
    view.showMatch();
  }
</script>

<div class="toolbar">
  <h2 id="stream-stdout">Standard output</h2>
  <div class="search">
    <svg viewBox="0 0 24 24" aria-hidden="true">
      <circle cx="10" cy="10" r="7" /><path d="M15 15l6 6" />
    </svg>
    <input type="search" disabled={output.partial}
      placeholder={output.partial ? 'Loading earlier output…' : 'Find in output'} aria-label="Find in output"
      value={query} oninput={event => { query = event.currentTarget.value; void find(0); }}
      onkeydown={event => { if (event.key === 'Enter') void find(event.shiftKey ? -1 : 1); }} />
    <span role="status">{query ? matches.count ? `${selected + 1} / ${matches.count}` : 'No matches' : ''}</span>
    <button aria-label="Previous match" disabled={!matches.count} onclick={() => find(-1)}>↑</button>
    <button aria-label="Next match" disabled={!matches.count} onclick={() => find(1)}>↓</button>
  </div>
  <DownloadOutput {output} {number} stream="stdout" />
</div>
{#if output.info}<div class="info muted" role="note" aria-label="Standard output status">{output.info}</div>{/if}
<OutputView bind:this={view} {output} label="Standard output" follow bind:paused
  {query} matchPage={matches.page} matchIndex={matches.index} />
<div class="footer">
  {#if paused !== undefined}
    <span>Follow paused{unread ? ` · ${unread} new ${unread === 1 ? 'line' : 'lines'}` : ''}</span>
    <button class="primary" onclick={() => view.jump()}>↓ Jump to latest</button>
  {:else}
    <span class="live">Following output</span>
  {/if}
</div>

<style>
  .toolbar, .footer {
    display: flex; align-items: center; justify-content: space-between;
    gap: .5rem; padding: .625rem .875rem; flex-wrap: wrap;
  }
  .toolbar { background: var(--subtle); border-bottom: 1px solid var(--line); }
  h2 { margin: 0; }
  .search {
    margin-inline-start: auto;
    display: flex; align-items: center; background: var(--surface);
    border: 1px solid var(--control-edge); font-size: .875rem; max-width: 100%;
  }
  svg { flex: none; width: 1.125rem; margin-left: .5rem; fill: none; stroke: currentColor; stroke-width: 2; }
  input { width: 12rem; min-width: 0; border: none; padding: .4rem; }
  .search span { white-space: nowrap; margin-right: .5rem; font-size: .8125rem; }
  .search button { border: none; border-left: 1px solid var(--line); align-self: stretch; }
  .search :focus-visible { outline-offset: -3px; }
  .live::before { content: "● "; }
  .info, .footer { font-size: .875rem; padding: .375rem .875rem; }
  .footer { border-top: 1px solid var(--line); min-height: 3.5rem; color: var(--muted); }
  @media (max-width: 50rem) {
    .search { width: 100%; order: 1; }
    input { flex: 1; }
    .toolbar, .footer { padding: .5rem; }
  }
</style>
