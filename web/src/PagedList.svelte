<script lang="ts" generics="Item, Cursor">
  import { onMount, tick, type Snippet } from 'svelte';
  import ActionButton from './ActionButton.svelte';
  import { poll } from './poll';
  import { errorMessage, type Actions } from './view';

  let { load, cursor, row, list, actions, pageSize = 20, empty = 'No items.', more = 'Show more' }: {
    load: (after?: Cursor, signal?: AbortSignal) => Promise<Item[]>;
    cursor: (item: Item) => Cursor;
    row?: Snippet<[Item]>;
    list?: Snippet<[Item[]]>;
    actions: Actions;
    pageSize?: number;
    empty?: string;
    more?: string;
  } = $props();

  let items = $state<Item[]>([]);
  let loaded = $state(false);
  let refreshError = $state('');
  let feedback = $state('');
  let next = $state<Item>();
  let pageCount = 1;
  let pending: Promise<void> | undefined;
  let loadingMore = false;
  let lifetime: AbortSignal;

  async function refresh(signal: AbortSignal) {
    try {
      const updated: Item[] = [];
      let last: Item | undefined;
      for (let index = 0; index < pageCount; index++) {
        const page = await load(last === undefined ? undefined : cursor(last), signal);
        if (signal.aborted) return;
        updated.push(...page);
        last = page.length === pageSize ? page.at(-1) : undefined;
        if (last === undefined) break;
      }
      items = updated;
      next = last;
      loaded = true;
      refreshError = '';
    } catch (error) {
      if (!signal.aborted) refreshError = errorMessage(error);
    }
  }

  async function update(signal: AbortSignal) {
    if (loadingMore || pending) return;
    pending = refresh(signal);
    await pending;
    pending = undefined;
  }

  onMount(() => poll(signal => {
    lifetime = signal;
    return update(signal);
  }));

  export async function reload() {
    await pending;
    if (!lifetime.aborted) await update(lifetime);
  }

  async function showMore() {
    loadingMore = true;
    try {
      await pending;
      if (lifetime.aborted || next === undefined) return;
      const page = await load(cursor(next), lifetime);
      if (lifetime.aborted) return;
      pageCount++;
      items.push(...page);
      next = page.length === pageSize ? page.at(-1) : undefined;
      feedback = page.length ? `${items.length} items shown.` : 'All items shown.';
      if (!next) await tick().then(() => document.getElementById('content')?.focus());
    } catch (error) {
      if (!lifetime.aborted) throw error;
    } finally {
      loadingMore = false;
    }
  }
</script>

<div>
  <span class="visually-hidden" role="status">{feedback}</span>
  {#if refreshError}<p class="notice" role="status">Could not refresh. {refreshError}</p>{/if}
  {#if !loaded}
    {#if refreshError}
      <ActionButton {actions} action={() => update(lifetime)}>Retry loading</ActionButton>
    {:else}
      <p class="muted">Loading…</p>
    {/if}
  {:else if items.length === 0}
    <p class="muted">{empty}</p>
  {:else if list}
    {@render list(items)}
  {:else if row}
    {#each items as item (cursor(item))}
      {@render row(item)}
    {/each}
  {/if}
</div>
{#if next !== undefined}
  <div class="actions">
    <ActionButton {actions} action={showMore}>{more}</ActionButton>
  </div>
{/if}
