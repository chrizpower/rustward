<script module lang="ts">
  const options: Intl.DateTimeFormatOptions = {
    year: 'numeric', month: 'short', day: 'numeric',
    hour: '2-digit', minute: '2-digit', second: '2-digit',
    hourCycle: 'h23', timeZoneName: 'shortOffset',
  };
  const seconds = new Intl.DateTimeFormat(undefined, options);
  const milliseconds = new Intl.DateTimeFormat(undefined, { ...options, fractionalSecondDigits: 3 });
</script>

<script lang="ts">
  let { ms }: { ms: number | null } = $props();
</script>

{#if ms === null}
  <span class="muted">Unknown</span>
{:else}
  {@const iso = new Date(ms).toISOString()}
  {@const utc = iso.replace('T', ' ').replace(/(?:\.000)?Z$/, ' UTC')}
  <time datetime={iso} title={utc}>{(ms % 1000 ? milliseconds : seconds).format(ms)}</time>
{/if}
