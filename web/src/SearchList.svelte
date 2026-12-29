<script lang="ts" generics="K extends Kind">
  import './search.css';
  import { onMount, tick, untrack, type Snippet } from 'svelte';
  import { searchPage, type ListRows } from './api';
  import { errorMessage, href, label } from './view';
  import { poll } from './poll';
  import { due, exactRun, listUrl, pageRequest, ranges, readFilters, results, sizes, sorts, states,
    type Filters, type Kind, type TableSort } from './search';

  let { kind, list, locked = false, onUpdate }: {
    kind: K;
    list: Snippet<[ListRows[K][], boolean, TableSort]>;
    locked?: boolean;
    onUpdate?: (items: ListRows[K][]) => void;
  } = $props();
  const initial = untrack(() => readFilters(kind, new URLSearchParams(location.hash.split('?')[1])));
  let fields = $state(initial);
  let query = $state(initial.q);
  let page = $state.raw<{ items: ListRows[K][]; total: number }>();
  let error = $state('');
  let waiting = $state(false);
  let changed = $state(false);
  let invalidRange = $state(false);
  let container: HTMLDivElement;
  let request: AbortController | undefined;
  let timer: ReturnType<typeof setTimeout>;
  const isRun = $derived(kind === 'runs' || kind === 'queue');
  const exact = $derived(exactRun(kind, fields.q));
  const empty = { runs: 'No runs yet.', queue: 'No queued runs.', schedules: 'No schedules.', tasks: 'No tasks.' };
  const filtered = $derived(fields.q || fields.task || fields.state || fields.result || fields.trigger || fields.range);
  const pages = $derived(Math.max(1, Math.ceil((page?.total ?? 0) / fields.size)));
  const sort = $derived({ key: fields.sort, desc: fields.order === 'desc', change: changeSort });
  const placeholder = $derived(isRun ? 'Search task, #number or run ID' :
    kind === 'tasks' ? 'Search task name or ID' : 'Search schedule or task');

  function changeSort(key: string) {
    if (locked) return;
    const desc = fields.sort === key ? fields.order === 'asc' : ['number', 'duration', 'completed', 'latest', 'last'].includes(key);
    update({ sort: key, order: desc ? 'desc' : 'asc' });
  }

  function update(changes: Partial<Filters>, open = false) {
    clearTimeout(timer);
    fields = { ...fields, page: 1, q: query, ...changes };
    if (fields.range !== 'custom') fields.start = fields.end = '';
    if (exactRun(kind, fields.q)) fields.page = 1;
    history.replaceState(null, '', listUrl(kind, fields));
    void load(false, open);
  }

  function clear() {
    query = '';
    update({ ...readFilters(kind), size: fields.size, view: fields.view });
  }

  async function load(background = false, open = false) {
    if (background && (request || locked || query !== fields.q || document.hidden)) return;
    request?.abort();
    const controller = new AbortController();
    request = controller;
    if (!background) {
      waiting = true;
      changed = false;
      error = '';
    }
    try {
      invalidRange = true;
      const params = pageRequest(kind, fields);
      invalidRange = false;
      const data = await searchPage(kind, params, controller.signal);
      if (controller.signal.aborted || (background && locked)) return;
      error = '';
      if (open && exact && data.items.length === 1 && 'run_id' in data.items[0]) {
        location.hash = href('run', data.items[0].run_id);
        return;
      }
      const frame = container.querySelector('.table-frame');
      if (background && page?.items.length && kind !== 'queue') {
        const identity = (item: ListRows[K]) => 'id' in item ? item.id : item.run_id;
        const moved = data.items.some((item, i) => page?.items[i] && identity(item) !== identity(page.items[i]));
        if (moved && (kind === 'runs' || fields.page > 1 || container.contains(document.activeElement)
            || frame?.scrollTop || container.getBoundingClientRect().top < 0)) {
          changed = true;
          return;
        }
      }
      if (fields.page > 1 && !data.items.length) {
        update({ page: Math.max(1, Math.ceil(data.total / fields.size)) });
        return;
      }
      changed = false;
      const first = !page;
      page = data;
      onUpdate?.(data.items);
      if ((!background && !locked) || first) {
        await tick();
        if (controller.signal.aborted) return;
        const table = container.querySelector('.table-frame');
        const saved = first && history.state?.list;
        table?.scrollTo(saved?.left || 0, saved?.top || 0);
        if (saved) window.scrollTo(0, saved.y);
      }
    } catch (issue) {
      if (!controller.signal.aborted) {
        error = errorMessage(issue);
        if (!background && !locked) page = undefined;
      }
    } finally {
      if (request === controller) {
        request = undefined;
        waiting = false;
      }
    }
  }

  export async function reload() { await load(); }

  function goToPage(number: number) {
    if (!Number.isInteger(number) || number < 1 || number > pages || number === fields.page) return;
    update({ page: number });
    if (container.getBoundingClientRect().top < 0) container.scrollIntoView();
  }

  onMount(() => {
    function remember(event: MouseEvent) {
      if (!(event.target instanceof Element) || !event.target.closest('a[href^="#"]')) return;
      const frame = container.querySelector('.table-frame');
      history.replaceState({ list: { y: window.scrollY, top: frame?.scrollTop, left: frame?.scrollLeft } }, '');
    }
    document.addEventListener('click', remember, true);
    const stop = poll(() => load(true));
    return () => {
      document.removeEventListener('click', remember, true);
      clearTimeout(timer);
      request?.abort();
      stop();
    };
  });
</script>

<div class="browser" bind:this={container}>
  <fieldset disabled={locked}>
    <legend class="visually-hidden">Filter {kind}</legend>
    <div class="tools">
      <form role="search" onsubmit={event => { event.preventDefault(); update({}, true); }}>
        <button aria-label="Search" type="submit">
          <svg aria-hidden="true" width="19" height="19" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2">
            <circle cx="10" cy="10" r="7"/><path d="m15 15 6 6"/>
          </svg>
        </button>
        <input type="search" aria-label={placeholder} {placeholder} maxlength="512" bind:value={query}
          oninput={() => { clearTimeout(timer); timer = setTimeout(() => update({}), 250); }} />
      </form>
      {#if kind !== 'tasks'}
        <select aria-label={kind === 'schedules' ? 'Next due' : 'Latest event date'} value={fields.range}
          onchange={event => update({ range: event.currentTarget.value })}>
          <option value="">{kind === 'schedules' ? 'Any due time' : 'All dates'}</option>
          {#each Object.entries(kind === 'schedules' ? due : ranges) as [value, name]}
            <option {value}>{name}</option>
          {/each}
        </select>
      {/if}
      {#if kind === 'tasks' || kind === 'runs'}
        <select aria-label={kind === 'tasks' ? 'Latest run result' : 'Result'} value={fields.result}
          onchange={event => update({ result: event.currentTarget.value, state: kind === 'runs' ? '' : fields.state })}>
          <option value="">{kind === 'tasks' ? 'All latest results' : 'All results'}</option>
          {#each results as value}<option {value}>{label(value)}</option>{/each}
        </select>
      {/if}
      {#if isRun}
        <select aria-label="Trigger" value={fields.trigger} onchange={event => update({ trigger: event.currentTarget.value })}>
          <option value="">All triggers</option><option value="manual">Manual</option><option value="scheduled">Scheduled</option>
        </select>
      {/if}
      {#if kind === 'tasks'}
        <div class="switch">
          {#each ['Detailed', 'Compact'] as name}
            {const view = $derived(name === 'Compact' ? 'compact' : '')}
            <button aria-pressed={fields.view === view} onclick={() => update({ view })}>{name}</button>
          {/each}
        </div>
      {/if}
      <button class="clear" disabled={!filtered && !query} onclick={clear}>Clear filters</button>
    </div>
    {#if fields.range === 'custom'}
      <div class="dates">
        <label>From <input type="date" value={fields.start} onchange={event => update({ start: event.currentTarget.value })} /></label>
        <label>Through <input type="date" value={fields.end} onchange={event => update({ end: event.currentTarget.value })} /></label>
      </div>
    {/if}
    <div class="options">
      {#if kind !== 'queue'}
        <div class="tabs">
          {#each [['', 'All'], ...Object.entries(states[kind])] as [state, name]}
            <button aria-pressed={fields.state === state}
              onclick={() => update({ state, result: kind === 'runs' ? '' : fields.result })}>{name}</button>
          {/each}
        </div>
      {/if}
      <div class="sort">
        <select aria-label="Sort by" value={fields.sort} onchange={event => changeSort(event.currentTarget.value)}>
          {#each Object.entries(sorts[kind]) as [value, name]}<option {value}>{name}</option>{/each}
        </select>
        <button aria-label={sort.desc ? 'Sort ascending' : 'Sort descending'} onclick={() => changeSort(fields.sort)}>
          {sort.desc ? '↓' : '↑'}
        </button>
      </div>
    </div>
    {#if exact}
      <p>{kind === 'queue' ? 'Looking up a queued run.' : 'Exact run lookup ignores other filters.'} Press Enter to open the run.</p>
    {:else if fields.task}
      <button class="remove" onclick={() => update({ task: '' })}>Task: {fields.task} ×</button>
    {/if}
    {#if !exact && fields.state === 'failed'}
      <p>Includes failure, timeout and interruption.</p>
    {:else if kind === 'schedules' && fields.state === 'gap'}
      <p>Gaps in the last 7 days with missed occurrences or an unknown count. Excludes first installation.</p>
    {:else if kind === 'schedules' && fields.state === 'skipped'}
      <p>Schedules with skipped occurrences in the last 7 days.</p>
    {:else if kind === 'schedules' && fields.state}
      <p>This filter uses the individual schedule setting.</p>
    {/if}
  </fieldset>
  {#if error}
    <p class="notice" role="status">{page ? 'Could not refresh. ' : ''}{error}
      {#if !page && !invalidRange}<button onclick={reload}>Retry loading</button>{/if}
    </p>
  {/if}
  {#if changed}<button class="refresh" disabled={locked} onclick={reload}>Show updated results</button>{/if}
  {#if page}
    <div class="results" aria-busy={waiting} inert={!locked && (waiting || query !== fields.q)}>
      {#if page.items.length}
        {@render list(page.items, fields.view === 'compact', sort)}
      {:else}
        <p role="status">{filtered ? 'No matches. Change or clear the filters.' : empty[kind]}</p>
      {/if}
    </div>
    <div class="pager">
      <span role="status">{page.total ? (fields.page - 1) * fields.size + 1 : 0}–{(fields.page - 1) * fields.size + page.items.length} of {page.total}</span>
      <label>Rows per page
        <select disabled={locked} value={fields.size} onchange={event => update({ size: Number(event.currentTarget.value) })}>
          {#each sizes as size}<option value={size}>{size}</option>{/each}
        </select>
      </label>
      {#if pages > 1}
        <label>Page
          <input type="number" min="1" max={pages} value={fields.page} disabled={locked || waiting}
            onchange={event => {
              goToPage(event.currentTarget.valueAsNumber);
              event.currentTarget.value = String(fields.page);
            }} />
          of {pages}
        </label>
      {/if}
      <div class="switch">
        <button disabled={locked || waiting || fields.page <= 1} onclick={() => goToPage(fields.page - 1)}>Previous</button>
        <button disabled={locked || waiting || fields.page >= pages} onclick={() => goToPage(fields.page + 1)}>Next</button>
      </div>
    </div>
  {:else if !error}
    <p role="status">Loading…</p>
  {/if}
</div>
