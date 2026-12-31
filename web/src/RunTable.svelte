<script lang="ts">
  import SortHeading from './SortHeading.svelte';
  import type { TableSort } from './search';
  import Timestamp from './Timestamp.svelte';
  import type { Snippet } from 'svelte';
  import type { RunRow } from './api';
  import { duration, href, label } from './view';

  let { runs, name, queued = false, sort, runAction }: {
    runs: RunRow[];
    name: string;
    queued?: boolean;
    sort?: TableSort;
    runAction?: Snippet<[RunRow]>;
  } = $props();
  const byCompletion = $derived(sort?.key === 'completed');
</script>

<!-- Children can overflow at narrow widths. Keyboard users need to focus the scroll region. -->
<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
<div class="table-frame" role="region" aria-label={name} tabindex="0">
  <table aria-label={name}>
    <thead>
      <tr><SortHeading {sort} field="number" title="Run" /><SortHeading {sort} field="task" title="Task" /><th scope="col">Phase and result</th>
        <SortHeading {sort} field="duration" title={queued ? 'Queue time' : 'Duration'} /><th scope="col">Trigger</th>
        <SortHeading {sort} field={byCompletion ? 'completed' : 'latest'} title={byCompletion ? 'Completed' : 'Latest event'} />
        {#if runAction}<th scope="col">Actions</th>{/if}</tr>
    </thead>
    <tbody>
      {#each runs as run (run.run_id)}
        {const event = $derived(run.completed_ms ?? run.dispatched_ms ?? run.admitted_ms ?? run.due_ms)}
        {const end = $derived(run.phase === 'completed' ? run.completed_ms : run.observed_ms)}
        <tr>
          <td><a href={href('run', run.run_id)} aria-label={`View run #${run.run_number}`}>
            <code>#{run.run_number}</code>
          </a></td>
          <td>
            {#if run.task_definition_available}
              <a href={href('task', run.task_id)}>{run.task_id}</a>
            {:else}
              {run.task_id}
            {/if}
            <span class="table-secondary">{run.task_label}</span>
            {#if run.phase === 'queued'}
              {#if run.repository_branch}<span class="table-secondary">Branch: <code>{run.repository_branch}</code></span>{/if}
              <span class="table-secondary">Runtime: <code>{run.runtime_id}</code></span>
            {/if}
          </td>
          <td>
            <span class={['status', { failure: run.result === 'failure' || run.result === 'timeout' }]}>
              {label(run.phase)}{run.result ? ` · ${label(run.result)}` : ''}
            </span>
            {#if run.review_required}
              <div><span class="status attention">Review required</span></div>
            {/if}
          </td>
          <td><code>{duration(queued ? run.admitted_ms : run.dispatched_ms, end)}</code></td>
          <td>{#if run.schedule_id}<a href={href('schedule', run.schedule_id)}>{run.schedule_id}</a>{:else}Manual{/if}</td>
          <td>
            {#if byCompletion && run.completed_ms === null}
              <span class="muted">—</span>
            {:else}
              <Timestamp ms={event} />
            {/if}
            {#if !byCompletion && event !== null}
              <span class="table-secondary">{run.completed_ms !== null ? 'Completed' :
                run.dispatched_ms !== null ? 'Dispatched' : run.admitted_ms !== null ? 'Admitted' : 'Due'}</span>
            {/if}
          </td>
          {#if runAction}<td>{@render runAction(run)}</td>{/if}
        </tr>
      {/each}
    </tbody>
  </table>
</div>
