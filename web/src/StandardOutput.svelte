<script lang="ts">
  import { tick } from 'svelte';
  import { lineCount, outputParts } from './output';

  let { text, info, first, dropped }: {
    text: string; info: string; first: number; dropped: number;
  } = $props();
  let view: HTMLPreElement;
  let paused = $state<{ lines: number; first: number; dropped: number; text: string }>();
  let query = $state('');
  let selected = $state(0);

  // Keep one bounded copy when the live buffer starts to discard the reader's lines.
  const held = $derived(paused && dropped > paused.dropped);
  const visible = $derived(held && paused ? paused.text : text);
  const lines = $derived(first - 1 + lineCount(text));
  const unread = $derived(paused ? lines - paused.lines : 0);

  function trackScroll() {
    if (view.scrollHeight - view.scrollTop - view.clientHeight <= 1) {
      paused = undefined;
    } else if (!paused) {
      paused = { lines, first, dropped, text };
    }
  }

  function follow() {
    if (!paused) view.scrollTop = view.scrollHeight;
  }

  $effect(() => {
    if (!text) paused = undefined;
    if (paused && !held) paused.text = text;
    follow();
  });

  function jump() {
    paused = undefined;
    view.focus({ preventScroll: true });
  }

  const matches = $derived.by(() => {
    if (!query) return [];
    const literal = query.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    return Array.from(visible.matchAll(new RegExp(literal, 'giu')), match => match.index);
  });
  const current = $derived(selected < matches.length ? selected : 0);
  // A common single character can match hundreds of thousands of times.
  const highlights = $derived(matches.length > 1000 ? [matches[current]] : matches);

  const parts = $derived(outputParts(visible, paused?.first ?? first, highlights, query.length));

  async function find(step: number) {
    selected = step && matches.length ? (current + step + matches.length) % matches.length : 0;
    await tick();
    const mark = view.querySelector('mark.current');
    if (mark) {
      view.scrollTop += mark.getBoundingClientRect().top - view.getBoundingClientRect().top - view.clientHeight / 2;
      trackScroll();
    }
  }
</script>

<div class="toolbar">
  <h2 id="stream-stdout">Standard output</h2>
  <div class="search">
    <svg viewBox="0 0 24 24" aria-hidden="true">
      <circle cx="10" cy="10" r="7" /><path d="M15 15l6 6" />
    </svg>
    <input type="search" placeholder="Find in output" aria-label="Find in output"
      value={query} oninput={event => { query = event.currentTarget.value; void find(0); }}
      onkeydown={event => { if (event.key === 'Enter') void find(event.shiftKey ? -1 : 1); }} />
    <span role="status">{query ? matches.length ? `${current + 1} / ${matches.length}` : 'No matches' : ''}</span>
    <button aria-label="Previous match" disabled={!matches.length} onclick={() => find(-1)}>↑</button>
    <button aria-label="Next match" disabled={!matches.length} onclick={() => find(1)}>↓</button>
  </div>
</div>
{#if info}<div class="info muted">{info}</div>{/if}
<!-- Keyboard users need to scroll retained output. -->
<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
<pre bind:this={view} role="region" aria-labelledby="stream-stdout" tabindex="0" onscroll={trackScroll}
  bind:clientHeight={null, follow}
>{#each parts as part}{#if part.number}<span
  class="number" aria-hidden="true" data-line={part.number}
></span>{:else if part.match !== undefined}<mark
  class:current={part.match === matches[current]}
>{part.text}</mark>{:else}{part.text}{/if}{/each}</pre>
<div class="footer">
  {#if paused}
    <span>Follow paused{unread ? ` · ${unread} new ${unread === 1 ? 'line' : 'lines'}` : ''}</span>
    <button class="primary" onclick={jump}>↓ Jump to latest</button>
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
    display: flex; align-items: center; background: var(--surface);
    border: 1px solid var(--control-edge); font-size: .875rem; max-width: 100%;
  }
  svg { flex: none; width: 1.125rem; margin-left: .5rem; fill: none; stroke: currentColor; stroke-width: 2; }
  input { width: 12rem; min-width: 0; border: none; padding: .4rem; }
  .search span { white-space: nowrap; margin-right: .5rem; font-size: .8125rem; }
  .search button { border: none; border-left: 1px solid var(--line); align-self: stretch; }
  .search :focus-visible, pre:focus-visible { outline-offset: -3px; }
  pre {
    min-height: 0; flex: 1; max-height: none; background: var(--surface); border: none;
    overflow-anchor: none; scrollbar-gutter: stable; font-size: .875rem; line-height: 1.65;
  }
  pre { padding-inline-start: 9ch; }
  .number::before {
    content: attr(data-line); display: inline-block; width: 7ch; margin: 0 1ch 0 -8ch;
    border-right: 1px solid var(--line); text-align: right; padding-right: 1ch;
    box-sizing: border-box; color: var(--muted); user-select: none;
  }
  mark { color: var(--attention-ink); background: var(--attention-surface); }
  mark.current { color: var(--button-ink); background: var(--blue); }
  .live::before { content: "● "; }
  .info, .footer { font-size: .875rem; padding: .375rem .875rem; }
  .footer { border-top: 1px solid var(--line); min-height: 3.5rem; color: var(--muted); }
  @media (max-width: 50rem) {
    .search { width: 100%; }
    input { flex: 1; }
    .toolbar, .footer { padding: .5rem; }
    pre { padding: .625rem .625rem .625rem 8ch; font-size: .75rem; }
  }
</style>
