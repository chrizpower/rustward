<script lang="ts">
  import type { TableSort } from './search';
  let { sort, field, title }: { sort?: TableSort; field: string; title: string } = $props();
  const selected = $derived(sort?.key === field);
</script>

<th scope="col" aria-sort={selected ? (sort?.desc ? 'descending' : 'ascending') : undefined}>
  {#if sort}
    <button type="button" onclick={() => sort?.change(field)}>{title}<span aria-hidden="true">{selected ? sort.desc ? '↓' : '↑' : '↕'}</span></button>
  {:else}
    {title}
  {/if}
</th>

<style>
  button { display: inline-flex; align-items: center; gap: .35rem; text-align: start; font-weight: 750;
    background: transparent; border: 0; padding: .2rem 0; margin: -.2rem 0; }
  span { color: var(--muted); }
  [aria-sort] span { color: var(--blue); }
</style>
