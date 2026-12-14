<script lang="ts">
  import type { OutputBuffer } from './output.svelte';
  import type { StreamName } from './api';

  let { output, number, stream }: {
    output: OutputBuffer; number?: string; stream: StreamName;
  } = $props();
  const label = $derived(stream === 'stdout' ? 'standard output' : 'standard error');

  function download() {
    const link = document.createElement('a');
    link.href = URL.createObjectURL(output.file());
    link.download = `run-${number}-${stream}.log`;
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 1000);
  }
</script>

<button type="button" aria-label={`Download ${label}`} onclick={download}
  disabled={!number || !output.offset || output.loading}>
  <svg viewBox="0 0 20 20" aria-hidden="true"><path d="M10 2v11m-5-5 5 5 5-5M3 13v4h14v-4" /></svg>
  <span>{output.loading ? 'Loading…' : 'Download'}</span>
</button>

<style>
  button { display: flex; align-items: center; gap: .4rem; padding: .4rem .55rem; font-size: .875rem; }
  svg { width: 1rem; height: 1rem; fill: none; stroke: currentColor; stroke-width: 1.75; }
  @media (max-width: 32rem) {
    span { display: none; }
  }
</style>
