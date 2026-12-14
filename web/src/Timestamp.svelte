<script module lang="ts">
  const options: Intl.DateTimeFormatOptions = {
    year: 'numeric', month: 'short', day: 'numeric',
    hour: '2-digit', minute: '2-digit', second: '2-digit',
    hourCycle: 'h23', timeZoneName: 'shortOffset',
  };
  const minutes = new Intl.DateTimeFormat(undefined, { ...options, year: undefined, second: undefined });
  const seconds = new Intl.DateTimeFormat(undefined, options);
  const milliseconds = new Intl.DateTimeFormat(undefined, { ...options, fractionalSecondDigits: 3 });
</script>

<script lang="ts">
  let { ms, compact = false }: { ms: number | null; compact?: boolean } = $props();
</script>

{#if ms === null}
  <span class="muted">Unknown</span>
{:else}
  {@const iso = new Date(ms).toISOString()}
  {@const utc = iso.replace('T', ' ').replace(/(?:\.000)?Z$/, ' UTC')}
  {@const format = compact ? minutes : ms % 1000 ? milliseconds : seconds}
  <time datetime={iso} title={utc}>{format.format(ms)}</time>
{/if}
