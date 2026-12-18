<script module lang="ts">
  const options: Intl.DateTimeFormatOptions = {
    month: 'short', day: 'numeric',
    hour: '2-digit', minute: '2-digit',
    hourCycle: 'h23', timeZoneName: 'shortOffset',
  };
  const currentYear = new Intl.DateTimeFormat(undefined, options);
  const otherYear = new Intl.DateTimeFormat(undefined, { ...options, year: 'numeric' });
</script>

<script lang="ts">
  let { ms }: { ms: number | null } = $props();
</script>

{#if ms === null}
  <span class="muted">Unknown</span>
{:else}
  {@const date = new Date(ms)}
  {@const iso = date.toISOString()}
  {@const utc = iso.replace('T', ' ').replace(/(?:\.000)?Z$/, ' UTC')}
  {@const format = date.getFullYear() === new Date().getFullYear() ? currentYear : otherYear}
  <time datetime={iso} title={utc}>{format.format(date)}</time>
{/if}
