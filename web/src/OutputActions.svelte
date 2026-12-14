<script lang="ts">
  import type { OutputBuffer } from './output.svelte';
  import type { StreamName } from './api';

  let { output, number, stream }: {
    output: OutputBuffer; number?: string; stream: StreamName;
  } = $props();
  const label = $derived(stream === 'stdout' ? 'standard output' : 'standard error');

  const unavailable = $derived(!output.offset || output.loading);
  let copying = $state(false);
  let result = $state<'copied' | 'failed'>();

  $effect(() => {
    if (!result) return;
    const timer = setTimeout(() => result = undefined, result === 'copied' ? 2000 : 5000);
    return () => clearTimeout(timer);
  });

  async function copy() {
    if (copying) return;
    copying = true;
    result = undefined;
    try {
      await navigator.clipboard.writeText(output.pages.join(''));
      result = 'copied';
    } catch {
      result = 'failed';
    } finally {
      copying = false;
    }
  }

  function download() {
    const link = document.createElement('a');
    link.href = URL.createObjectURL(output.file());
    link.download = `run-${number}-${stream}.log`;
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 1000);
  }
</script>

<div class="output-actions">
  <button type="button" aria-label={`Copy ${label}`} title={`Copy ${label}`} onclick={copy}
    disabled={unavailable} aria-disabled={copying || undefined}>
    <svg viewBox="0 0 20 20" aria-hidden="true">
      {#if result === 'copied'}
        <path d="m3 10 5 5 9-10" />
      {:else}
        <rect x="7" y="7" width="10" height="11" rx="1" />
        <path d="M13 5V2H3v11h2" />
      {/if}
    </svg>
    <span>{result === 'copied' ? 'Copied' : 'Copy'}</span>
  </button>
  <button type="button" aria-label={`Download ${label}`} title={`Download ${label}`} onclick={download}
    disabled={!number || unavailable}>
    <svg viewBox="0 0 20 20" aria-hidden="true"><path d="M10 2v11m-5-5 5 5 5-5M3 13v4h14v-4" /></svg>
    <span>{output.loading ? 'Loading…' : 'Download'}</span>
  </button>
  <div role="status" class:visually-hidden={result !== 'failed'} class:above={stream === 'stderr'} class:failed={result === 'failed'}>
    {#if result === 'copied'}Copied {label}.{:else if result === 'failed'}Could not copy {label}. Try Download.{/if}
  </div>
</div>

<style>
  .output-actions { position: relative; display: flex; gap: .5rem; }
  [role=status].failed {
    color: var(--error); background: var(--error-surface); pointer-events: none;
    position: absolute; top: calc(100% + .25rem); right: 0; z-index: 1;
    width: max-content; max-width: min(18rem, 80vw); font-size: .875rem;
    border: 1px solid var(--frame); padding: .4rem .65rem;
  }
  [role=status].above { top: auto; bottom: calc(100% + .25rem); }
  @media (min-width: 32.01rem) { button:first-child { min-width: 6rem; justify-content: center; } }
  button { display: flex; align-items: center; gap: .4rem; padding: .4rem .55rem; font-size: .875rem; }
  svg { width: 1rem; height: 1rem; fill: none; stroke: currentColor; stroke-width: 1.75; }
  @media (max-width: 32rem) {
    span { display: none; }
  }
</style>
