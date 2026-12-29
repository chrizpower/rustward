<script lang="ts">
  import { flushSync, tick } from 'svelte';
  import { outputParts, pageLines, type OutputBuffer } from './output.svelte';

  let { output, label, follow = false, query = '', matchPage = -1, matchIndex = -1,
    paused = $bindable<number | undefined>() }: {
    output: OutputBuffer; label: string; follow?: boolean; query?: string;
    matchPage?: number; matchIndex?: number; paused?: number;
  } = $props();
  let view: HTMLPreElement;
  let startPage = $state(0);
  const pages = $derived(output.pages);
  const following = $derived(follow && paused === undefined);
  const lastStart = $derived(Math.max(0, pages.length - 3));
  const first = $derived(following ? lastStart : Math.min(startPage, lastStart));
  const visible = $derived(pages.slice(first, first + 3));
  // Cap each spacer separately so appending text cannot move the paused page.
  const height = (count: number) => Math.min(count * pageLines * 22, 6_000_000);
  const before = $derived(height(first));
  const remaining = $derived(pages.length - first - visible.length);
  const after = $derived(height(remaining));

  function bottom() {
    if (following && view) view.scrollTop = view.scrollHeight;
  }

  $effect(() => {
    if (!output.offset) {
      startPage = 0;
      paused = undefined;
    }
    bottom();
  });

  // Keep the same line in view if the user scrolled up before history arrived.
  let preview: OutputBuffer | undefined;
  $effect.pre(() => {
    const previous = preview;
    preview = output.partial ? output : undefined;
    if (!previous || preview || !output.offset || paused === undefined) return;
    const added = output.lines - previous.lines;
    paused += added;
    const top = view.getBoundingClientRect().top;
    const anchor = Array.from(view.querySelectorAll<HTMLElement>('[data-line]'))
      .find(line => line.getBoundingClientRect().bottom > top);
    if (!anchor) return;
    const line = Number(anchor.dataset.line) + added;
    const position = anchor.getBoundingClientRect().top;
    startPage = Math.max(0, Math.floor((line - 1) / pageLines) - 1);
    void tick().then(() => {
      const current = view?.querySelector(`[data-line="${line}"]`);
      if (current) view.scrollTop += current.getBoundingClientRect().top - position;
    });
  });

  function toEnd() {
    flushSync(() => {
      paused = undefined;
      startPage = lastStart;
    });
    view.scrollTop = view.scrollHeight;
  }

  export function jump() {
    toEnd();
    view.focus({ preventScroll: true });
  }

  function navigate(event: KeyboardEvent) {
    if (event.shiftKey || event.altKey || event.metaKey) return;
    if (event.key === 'End') {
      event.preventDefault();
      toEnd();
    } else if (event.key === 'Home') {
      event.preventDefault();
      flushSync(() => {
        if (follow && view.scrollHeight > view.clientHeight) paused ??= output.lines;
        startPage = 0;
      });
      view.scrollTop = 0;
    }
  }

  export function showMatch() {
    if (matchPage < 0) return;
    flushSync(() => {
      paused ??= output.lines;
      startPage = Math.min(lastStart, Math.max(0, matchPage - 1));
    });
    const mark = view.querySelector('mark.current');
    if (mark) {
      view.scrollTop += mark.getBoundingClientRect().top - view.getBoundingClientRect().top - view.clientHeight / 2;
      track();
    }
  }

  function track() {
    if (!view.clientHeight) return;
    const atEnd = view.scrollHeight - view.scrollTop - view.clientHeight <= 1;
    if (atEnd) {
      if (first !== lastStart || (follow && !following)) toEnd();
      return;
    }
    const top = view.getBoundingClientRect().top;
    const blocks = Array.from(view.querySelectorAll<HTMLElement>('[data-page]'));
    const anchor = blocks.find(block => {
      const rect = block.getBoundingClientRect();
      return rect.bottom > top && rect.top < top + view.clientHeight;
    });
    const previous = anchor?.getBoundingClientRect().top;
    let target = 0;
    if (anchor) {
      target = Number(anchor.dataset.page);
    } else if (view.scrollTop < before) {
      target = Math.floor(first * view.scrollTop / before);
    } else if (after) {
      const distance = view.scrollHeight - view.scrollTop;
      target = Math.max(0, pages.length - Math.ceil(remaining * distance / after));
    }
    flushSync(() => {
      if (follow) paused ??= output.lines;
      startPage = Math.min(lastStart, Math.max(0, target - 1));
    });
    // Correct for wrapped lines when a spacer replaces a rendered page.
    if (anchor && previous !== undefined) {
      const shift = anchor.getBoundingClientRect().top - previous;
      if (shift) view.scrollTop += shift;
    } else if (target > 0) {
      const block = view.querySelector(`[data-page="${target}"]`);
      if (block) view.scrollTop += block.getBoundingClientRect().top - top;
    }
  }
</script>

<!-- The scroll region needs keyboard focus for Home and End to load distant pages. -->
<!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
<pre class={{ partial: output.partial }} bind:this={view} role="region" aria-label={label} tabindex="0" onscroll={track} onkeydown={navigate}
  bind:clientHeight={null, bottom}
><span class="space" style:height={before + 'px'}></span>{#each visible as text, i (first + i)}{const page = $derived(first + i)}{const current = $derived(page === matchPage ? matchIndex : -1)}<span
  class="page" data-page={page}
>{#each outputParts(text, page * pageLines + 1, query, current) as part}{#if part.number}<span
  class="number" aria-hidden="true" data-line={part.number}
></span>{:else if part.match !== undefined}<mark
  class={{ current: part.match === current }}
>{part.text}</mark>{:else}{part.text}{/if}{/each}</span>{/each}<span
  class="space" style:height={after + 'px'}
></span></pre>

<style>
  pre {
    min-height: 0; flex: 1; max-height: none; background: var(--surface); border: none;
    overflow-anchor: none; scrollbar-gutter: stable; font-size: .875rem; line-height: 1.65;
    padding-inline-start: 10ch; contain: size;
  }
  pre:focus-visible { outline-offset: -3px; }
  .space, .page { display: block; }
  .partial .number::before { visibility: hidden; }
  .number::before {
    content: attr(data-line); display: inline-block; width: 9ch; margin: 0 1ch 0 -10ch;
    border-right: 1px solid var(--line); text-align: right; padding-right: 1ch;
    box-sizing: border-box; color: var(--muted); user-select: none;
  }
  mark { color: var(--attention-ink); background: var(--attention-surface); }
  mark.current { color: var(--button-ink); background: var(--blue); }
  @media (max-width: 50rem) {
    pre { padding: .625rem .625rem .625rem 10ch; font-size: .75rem; }
  }
</style>
